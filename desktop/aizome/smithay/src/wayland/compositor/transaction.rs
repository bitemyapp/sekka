// Every surface accumulates its own committed updates and the direct
// dependencies captured by those commits. A parent takes that transaction
// by value. Future child commits cannot alter the submitted snapshot.
// A client's queue orders transactions sharing surfaces and waits for
// their blockers before applying them. See wl_surface.commit.

use std::{
    collections::HashSet,
    fmt,
    sync::{atomic::AtomicBool, Arc},
};

use indexmap::IndexMap;
use wayland_server::{protocol::wl_surface::WlSurface, DisplayHandle, Resource, Weak};

use crate::utils::Serial;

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

#[derive(Debug)]
pub(crate) struct Transaction {
    // The common one-surface transaction needs no collection allocation.
    root: (Weak<WlSurface>, Serial),
    descendants: IndexMap<Weak<WlSurface>, Serial>,
    blockers: Vec<Box<dyn Blocker + Send>>,
}

impl fmt::Debug for Box<dyn Blocker + Send> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Blocker").field("state", &self.state()).finish()
    }
}

impl Transaction {
    pub(super) fn new(surface: &WlSurface, id: Serial, blockers: Vec<Box<dyn Blocker + Send>>) -> Self {
        Self {
            root: (surface.downgrade(), id),
            descendants: IndexMap::new(),
            blockers,
        }
    }

    pub(super) fn take_child(&mut self, mut child: Self) {
        // Move a whole chain in constant time. Draining into a new map
        // at every level would retain quadratic capacity on deep trees.
        if self.descendants.is_empty() {
            self.descendants = child.descendants;
        } else {
            for (surface, id) in child.descendants {
                self.include(surface, id);
            }
        }
        self.include(child.root.0, child.root.1);
        if self.blockers.is_empty() {
            self.blockers = child.blockers;
        } else {
            self.blockers.append(&mut child.blockers);
        }
    }

    fn include(&mut self, surface: Weak<WlSurface>, id: Serial) {
        let latest = self.descendants.entry(surface).or_insert(id);
        if *latest < id {
            *latest = id;
        }
    }

    fn surfaces(&self) -> impl Iterator<Item = &Weak<WlSurface>> {
        std::iter::once(&self.root.0).chain(self.descendants.keys())
    }

    /// Computes the global state of the transaction with regard to its blockers
    ///
    /// The logic is:
    ///
    /// - if at least one blocker is cancelled, the transaction is cancelled
    /// - otherwise, if at least one blocker is pending, the transaction is pending
    /// - otherwise, all blockers are released, and the transaction is also released
    pub(crate) fn state(&self) -> BlockerState {
        // In case all of our surfaces have been destroyed we can cancel this transaction
        // as we won't apply its state anyway
        if !self.surfaces().any(Weak::is_alive) {
            return BlockerState::Cancelled;
        }

        use BlockerState::*;
        self.blockers
            .iter()
            .fold(Released, |acc, blocker| match (acc, blocker.state()) {
                (Cancelled, _) | (_, Cancelled) => Cancelled,
                (Pending, _) | (_, Pending) => Pending,
                (Released, Released) => Released,
            })
    }

    pub(crate) fn apply<C: CompositorHandler + 'static>(self, dh: &DisplayHandle, state: &mut C) {
        // The root was fixed at submission. A later set_sync/set_desync
        // cannot change which commit makes the whole tree visible.
        let mut detached = Vec::new();
        for (surface, id) in &self.descendants {
            let Ok(child) = surface.upgrade() else { continue };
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
        if let Ok(root) = surface.upgrade() {
            PrivateSurfaceData::with_states(&root, |states| states.cached_state.apply_state(id, dh));
            PrivateSurfaceData::invoke_post_commit_hooks::<C>(state, dh, &root);
            state.commit(&root);
        }
    }
}

// This queue should be per-client
#[derive(Debug, Default)]
pub(crate) struct TransactionQueue {
    transactions: Vec<Transaction>,
    // we keep the hashset around to reuse allocations
    seen_surfaces: HashSet<u32>,
}

impl TransactionQueue {
    pub(crate) fn append(&mut self, t: Transaction) {
        self.transactions.push(t);
    }

    pub(crate) fn take_ready(&mut self) -> Vec<Transaction> {
        // FIXME: Get rid of this allocation here
        let mut ready_transactions = Vec::new();
        // this is a very non-optimized implementation
        // we just iterate over the queue of transactions, keeping track of which
        // surface we have seen as they encode transaction dependencies
        self.seen_surfaces.clear();
        // manually iterate as we're going to modify the Vec while iterating on it
        let mut i = 0;
        // the loop will terminate, as at every iteration either i is incremented by 1
        // or the lenght of self.transactions is reduced by 1.
        while i < self.transactions.len() {
            let mut skip = false;
            // does the transaction have any active blocker?
            match self.transactions[i].state() {
                BlockerState::Cancelled => {
                    // this transaction is cancelled, remove it without further processing
                    self.transactions.remove(i);
                    continue;
                }
                BlockerState::Pending => {
                    skip = true;
                }
                BlockerState::Released => {}
            }
            // if not, does this transaction depend on any previous transaction?
            if !skip {
                for s in self.transactions[i].surfaces() {
                    // TODO: is this alive check still needed?
                    if !s.is_alive() {
                        continue;
                    }
                    if self.seen_surfaces.contains(&s.id().protocol_id()) {
                        skip = true;
                        break;
                    }
                }
            }

            if skip {
                // this transaction is not yet ready and should be skipped, add its surfaces to our
                // seen list
                for s in self.transactions[i].surfaces() {
                    // TODO: is this alive check still needed?
                    if !s.is_alive() {
                        continue;
                    }
                    self.seen_surfaces.insert(s.id().protocol_id());
                }
                i += 1;
            } else {
                // this transaction is to be applied, yay!
                ready_transactions.push(self.transactions.remove(i));
            }
        }

        ready_transactions
    }
}
