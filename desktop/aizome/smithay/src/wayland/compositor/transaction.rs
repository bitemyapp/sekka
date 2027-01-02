// A synchronized update stays on its surface until an independent
// commit reaches it. Only after all constraints are satisfied do those
// updates form a single transaction for the compositor to apply.

use std::{
    collections::{hash_map::Entry, HashMap, VecDeque},
    fmt,
    sync::{atomic::AtomicBool, Arc},
};

use indexmap::IndexMap;
use wayland_server::{protocol::wl_surface::WlSurface, DisplayHandle, Resource, Weak};

use crate::utils::{IsAlive, Serial};

use super::{tree::PrivateSurfaceData, CompositorHandler};

/// A readiness constraint on a committed update.
///
/// Blockers can delay application. They cannot cancel a snapshot since a
/// different transaction may also depend on that snapshot or its predecessors.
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
    pub(super) schedule: Schedule,
}

#[derive(Debug)]
pub(super) enum Schedule {
    Independent,
    Synchronized,
    Claimed(Weak<WlSurface>),
}

#[derive(Debug)]
pub(crate) struct Transaction {
    // The common one-surface transaction needs no collection allocation.
    root: (Weak<WlSurface>, Serial),
    descendants: IndexMap<Weak<WlSurface>, Descendant>,
}

#[derive(Debug)]
struct Descendant {
    id: Serial,
    covered: bool,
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
            let descendant = descendants.entry(child).or_insert(Descendant {
                id: update.id,
                covered: false,
            });
            if descendant.id < update.id {
                descendant.id = update.id;
            }
        }
        Self { root, descendants }
    }

    pub(crate) fn apply<C: CompositorHandler + 'static>(mut self, dh: &DisplayHandle, state: &mut C) {
        // The root was fixed at submission. A later set_sync/set_desync
        // cannot change which commit makes the whole tree visible.
        let mut has_detached = false;
        // All cached values, parent positions and membership must be
        // visible before any hook or compositor callback can observe them.
        for index in 0..self.descendants.len() {
            let (surface, descendant) = self.descendants.get_index(index).unwrap();
            let Some(child) = live(surface) else { continue };
            // A delayed commit can outlive the child's role or parent.
            // Only defer rendering if the submitted tree still covers it.
            let covered = PrivateSurfaceData::apply_state(&child, descendant.id, dh, |parent| {
                self.root.0 == *parent || self.descendants.contains_key(&parent.downgrade())
            });
            self.descendants.get_index_mut(index).unwrap().1.covered = covered;
            has_detached |= !covered;
        }
        if let Some(root) = live(&self.root.0) {
            PrivateSurfaceData::apply_state(&root, self.root.1, dh, |_| false);
        }
        for (surface, descendant) in &self.descendants {
            let Some(child) = live(surface) else { continue };
            PrivateSurfaceData::invoke_post_commit_hooks::<C>(state, dh, &child);
            if descendant.covered {
                state.commit_synchronized(&child);
            }
        }
        // Preserve detached callbacks after the descendant hooks without
        // allocating another collection. The common covered tree skips this pass.
        if has_detached {
            for (surface, descendant) in &self.descendants {
                if !descendant.covered {
                    if let Some(child) = live(surface) {
                        state.commit(&child);
                    }
                }
            }
        }
        let (surface, _) = self.root;
        if let Some(root) = live(&surface) {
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
    roots: VecDeque<Key>,
    // Only delayed work needs an index. Both kinds of update can be
    // predecessors of a later commit on the same surface.
    pending: HashMap<Key, Update>,
    // Reuse traversal storage across submissions, including wide trees.
    children: Vec<(Weak<WlSurface>, Update)>,
}

impl TransactionQueue {
    pub(super) fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    pub(super) fn submit(
        &mut self,
        surface: &WlSurface,
        updates: impl IntoIterator<Item = Update>,
    ) -> Vec<Transaction> {
        let mut ready = Vec::new();
        for mut root in updates {
            root.schedule = Schedule::Independent;
            let key = (surface.downgrade(), root.id.0);
            let candidate = self.is_candidate(&key);
            if self.consider(key, root, candidate, &mut ready) {
                self.retry(&mut ready);
            }
        }
        ready
    }

    // Collect exactly the prefix named by this edge. Each update moves
    // once, even for a diamond in the dependency graph. No surface lock
    // is held while following an edge to another surface.
    fn collect(&mut self, child: &Weak<WlSurface>, through: Serial, candidate: bool) {
        let start = self.children.len();
        if let Some(surface) = live(child) {
            PrivateSurfaceData::take_synchronized(&surface, through, |update| {
                self.children.push((child.clone(), update));
            });
        }
        // A root behind an earlier commit must claim new updates so
        // that desync cannot take them. Leave the already indexed part
        // alone until the root is eligible, or a burst costs O(n²).
        if !candidate || self.pending.is_empty() {
            return;
        }

        // Desync severs outside edges to promoted updates. Once we
        // have a real child edge, however, *every* predecessor counts,
        // even across changes in synchronization mode.
        let mut serial = self
            .children
            .get(start)
            .map_or(through.0, |(_, u)| u.id.0.wrapping_sub(1));
        while let Entry::Occupied(entry) = self.pending.entry((child.clone(), serial)) {
            if self.children.len() == start && matches!(entry.get().schedule, Schedule::Independent) {
                break;
            }
            let ((surface, _), update) = entry.remove_entry();
            self.children.push((surface, update));
            serial = serial.wrapping_sub(1);
        }
    }

    fn collect_children(&mut self, root: &Update, candidate: bool) {
        for (child, through) in &root.children {
            self.collect(child, *through, candidate);
        }
        let mut i = 0;
        while i < self.children.len() {
            for j in 0..self.children[i].1.children.len() {
                let (child, through) = self.children[i].1.children[j].clone();
                self.collect(&child, through, candidate);
            }
            i += 1;
        }
    }

    fn is_blocked(&self, surface: &Weak<WlSurface>, root: &Update) -> bool {
        let mut updates = std::iter::once((surface, root)).chain(self.children.iter().map(|(s, u)| (s, u)));
        updates.any(|(s, update)| {
            // Timers and fences on a destroyed surface may never fire.
            // Its surviving dependencies still have their own constraints.
            !update.blockers.is_empty()
                && live(s).is_some()
                && update.blockers.iter().any(|b| b.state() == BlockerState::Pending)
        })
    }

    // An independent update can only start a transaction at the
    // front of its surface queue. Check before following child edges:
    // after role reversal one of them may lead back to the predecessor.
    fn is_candidate(&self, key: &Key) -> bool {
        self.pending.is_empty() || !self.pending.contains_key(&(key.0.clone(), key.1.wrapping_sub(1)))
    }

    fn consider(&mut self, key: Key, root: Update, candidate: bool, ready: &mut Vec<Transaction>) -> bool {
        let before = self.pending.len();
        self.collect_children(&root, candidate);
        if !candidate || self.is_blocked(&key.0, &root) {
            self.pending
                .extend(self.children.drain(..).map(|(s, u)| ((s, u.id.0), u)));
            self.roots.push_back(key.clone());
            self.pending.insert(key, root);
            return false;
        }
        ready.push(Transaction::ready((key.0, root.id), &mut self.children));
        // Taking a shared prefix can make a different root eligible.
        self.pending.len() < before
    }

    fn retry(&mut self, ready: &mut Vec<Transaction>) {
        loop {
            let mut shared = false;
            for _ in 0..self.roots.len() {
                let key = self.roots.pop_front().unwrap();
                // Another candidate may already have applied this update
                // through a same-surface predecessor edge.
                if self.is_candidate(&key) {
                    if let Some(root) = self.pending.remove(&key) {
                        shared |= self.consider(key, root, true, ready);
                    }
                } else if self.pending.contains_key(&key) {
                    self.roots.push_back(key);
                }
            }
            if !shared {
                return;
            }
        }
    }

    pub(crate) fn take_ready(&mut self) -> Vec<Transaction> {
        let mut ready = Vec::new();
        self.retry(&mut ready);
        ready
    }
}
