// While synchronized, an update stays on its surface. A parent commit
// records the serial of its direct dependency. Only submission to the
// client's queue turns reachable updates into one atomic transaction.
// This distinction matters if a child moves or desynchronizes first.

use std::{
    collections::{HashSet, VecDeque},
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

    pub(super) fn include(
        &mut self,
        surface: &WlSurface,
        id: Serial,
        mut blockers: Vec<Box<dyn Blocker + Send>>,
    ) {
        let latest = self.descendants.entry(surface.downgrade()).or_insert(id);
        if *latest < id {
            *latest = id;
        }
        if self.blockers.is_empty() {
            self.blockers = blockers;
        } else {
            self.blockers.append(&mut blockers);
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
    transactions: VecDeque<Transaction>,
    // we keep the hashset around to reuse allocations
    seen_surfaces: HashSet<u32>,
}

impl TransactionQueue {
    pub(super) fn extend(&mut self, transactions: impl IntoIterator<Item = Transaction>) {
        self.transactions.extend(transactions);
    }

    pub(crate) fn take_ready(&mut self) -> Vec<Transaction> {
        let mut ready = Vec::new();
        self.seen_surfaces.clear();
        // Visit each entry once. Requeue delayed transactions in order
        // without shifting the rest of a potentially long timed burst.
        for _ in 0..self.transactions.len() {
            let tx = self.transactions.pop_front().unwrap();
            match tx.state() {
                BlockerState::Cancelled => continue,
                BlockerState::Released
                    if self.seen_surfaces.is_empty()
                        || !tx
                            .surfaces()
                            .any(|s| s.is_alive() && self.seen_surfaces.contains(&s.id().protocol_id())) =>
                {
                    ready.push(tx)
                }
                _ => {
                    self.seen_surfaces.extend(
                        tx.surfaces()
                            .filter(|s| s.is_alive())
                            .map(|s| s.id().protocol_id()),
                    );
                    self.transactions.push_back(tx);
                }
            }
        }
        ready
    }
}
