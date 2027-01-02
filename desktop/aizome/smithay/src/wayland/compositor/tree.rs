use crate::{
    utils::{
        hook::{Hook, HookId},
        IsAlive, Serial,
    },
    wayland::compositor::SUBSURFACE_ROLE,
};

use super::{
    cache::MultiCache,
    handlers::{is_effectively_sync, remove_child_metadata, ChildOrder, ChildPositions, SurfaceUserData},
    transaction::{Blocker, Schedule, TransactionQueue, Update},
    CompositorHandler, SurfaceAttributes, SurfaceData,
};
use std::{
    any::Any,
    collections::VecDeque,
    fmt,
    sync::{atomic::Ordering, Arc, Mutex, MutexGuard},
};
use wayland_server::{
    backend::ObjectId,
    protocol::{wl_output::Transform, wl_subsurface::WlSubsurface, wl_surface::WlSurface},
    DisplayHandle, Resource,
};

type CommitHook = dyn Fn(&mut dyn Any, &DisplayHandle, &WlSurface) + Send + Sync;
type DestructionHook = dyn Fn(&mut dyn Any, &WlSurface) + Send + Sync;

/// Node of a subsurface tree, holding some user specified data type U
/// at each node
///
/// This type is internal to Smithay, and should not appear in the
/// public API
///
/// It is a bidirectional tree, meaning we can move along it in both
/// direction (top-bottom or bottom-up). We are taking advantage of the
/// fact that lifetime of objects are decided by Wayland-server to ensure
/// the cleanup will be done properly, and we won't leak anything.
///
/// Association links construct commit dependencies. Applied child order,
/// including placement above or below the parent, is cached separately.
pub struct PrivateSurfaceData {
    subsurface: Option<SubsurfaceAssociation>,
    children: Vec<WlSurface>,
    public_data: SurfaceData,
    synchronized: VecDeque<Update>,
    blockers: Vec<Box<dyn Blocker + Send>>,
    current_txid: Serial,
    wakes_queue_on_destroy: bool,
    pre_commit_hooks: Vec<Hook<CommitHook>>,
    post_commit_hooks: Vec<Hook<CommitHook>>,
    destruction_hooks: Vec<Hook<DestructionHook>>,
}

// A parent may die before its child's role object. Retain its generational
// identity until its destructor; an orphan still has a wl_subsurface object.
// No role lookup or backend weak handle is needed for identity comparisons.
#[derive(Debug)]
struct SubsurfaceAssociation {
    role_id: ObjectId,
    parent: Option<WlSurface>,
}

impl fmt::Debug for PrivateSurfaceData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PrivateSurfaceData")
            .field("subsurface", &self.subsurface)
            .field("children", &self.children)
            .field("public_data", &self.public_data)
            .field("synchronized", &self.synchronized.len())
            .field("current_txid", &self.current_txid)
            .field("commit_hooks", &"...")
            .field("pre_commit_hooks.len", &self.pre_commit_hooks.len())
            .field("post_commit_hooks.len", &self.post_commit_hooks.len())
            .field("destruction_hooks.len", &self.destruction_hooks.len())
            .finish()
    }
}

/// An error type signifying that the surface already has a role and
/// cannot be assigned an other
///
/// Generated if you attempt a role operation on a surface that does
/// not have the role you asked for.
#[derive(Debug)]
pub struct AlreadyHasRole;

impl std::fmt::Display for AlreadyHasRole {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Surface already has a role.")
    }
}

impl std::error::Error for AlreadyHasRole {}

pub(super) enum SetParentError {
    AlreadyHasRole,
    BadParent,
}

pub enum Location {
    Before,
    After,
}

/// Possible actions to do after handling a node during tree traversal
#[derive(Debug)]
pub enum TraversalAction<T> {
    /// Traverse its children as well, providing them the data T
    DoChildren(T),
    /// Skip its children
    SkipChildren,
    /// Stop traversal completely
    Break,
}

impl PrivateSurfaceData {
    pub fn new() -> Mutex<PrivateSurfaceData> {
        Mutex::new(PrivateSurfaceData {
            subsurface: None,
            children: vec![],
            public_data: SurfaceData {
                role: Default::default(),
                data_map: Default::default(),
                cached_state: MultiCache::new(),
            },
            synchronized: Default::default(),
            blockers: Vec::new(),
            current_txid: Serial(0),
            wakes_queue_on_destroy: false,
            pre_commit_hooks: Vec::new(),
            post_commit_hooks: Vec::new(),
            destruction_hooks: Vec::new(),
        })
    }

    /// Cleans the `as_ref().user_data` of that surface, must be called when it is destroyed
    pub fn cleanup<D: CompositorHandler + 'static>(
        state: &mut D,
        surface_data: &SurfaceUserData,
        surface: &WlSurface,
    ) {
        Self::unset_parent(surface);

        let my_data_mutex = &surface_data.inner;
        let mut my_data = my_data_mutex.lock().unwrap();
        // Every orphan loses its parent association. Submit its local
        // updates outside the lock, retaining each update's constraints.
        let orphans = std::mem::take(&mut my_data.children);
        for child in &orphans {
            if let Some(association) = Self::lock_user_data(child).subsurface.as_mut() {
                association.parent = None;
            }
        }
        let mut guard = my_data.public_data.cached_state.get::<SurfaceAttributes>();
        guard.current().buffer = None;
        guard.discard_cached();
        // No wl_surface.commit, no wl_buffer.release.
        guard.pending().buffer = None;

        // Don't hold the mutex while the hooks are invoked.
        drop(guard);
        let hooks = std::mem::take(&mut my_data.destruction_hooks);
        // A compositor may hold a dead surface handle long after teardown.
        // Drop our handles to unsubmitted blockers outside the surface lock.
        let synchronized = std::mem::take(&mut my_data.synchronized);
        let blockers = std::mem::take(&mut my_data.blockers);
        drop(my_data);
        drop((synchronized, blockers));
        for hook in hooks {
            (hook.cb)(state, surface)
        }
        if orphans.is_empty() {
            return;
        }
        let Some(handle) = surface.handle().upgrade() else {
            return;
        };
        let dh = handle.into();
        for child in orphans {
            if child.alive() {
                Self::desynchronize(&child, &dh, state);
            }
        }
    }

    pub fn lock_user_data(surface: &WlSurface) -> MutexGuard<'_, PrivateSurfaceData> {
        surface.data::<SurfaceUserData>().unwrap().inner.lock().unwrap()
    }

    pub fn set_role(surface: &WlSurface, role: &'static str) -> Result<(), AlreadyHasRole> {
        let mut my_data = Self::lock_user_data(surface);
        if my_data.public_data.role.is_some() && my_data.public_data.role != Some(role) {
            return Err(AlreadyHasRole);
        }
        my_data.public_data.role = Some(role);
        Ok(())
    }

    pub fn get_role(surface: &WlSurface) -> Option<&'static str> {
        Self::lock_user_data(surface).public_data.role
    }

    pub fn with_states<T, F: FnOnce(&SurfaceData) -> T>(surface: &WlSurface, f: F) -> T {
        let guard = Self::lock_user_data(surface);
        f(&guard.public_data)
    }

    // Apply each snapshot before classifying the resulting applied tree.
    pub(super) fn apply_state(surface: &WlSurface, id: Serial, dh: &DisplayHandle) {
        let data = Self::lock_user_data(surface);
        data.public_data.cached_state.apply_state(id, dh);
        ChildPositions::apply(surface, &data.public_data);
    }

    pub fn add_blocker(surface: &WlSurface, blocker: impl Blocker + Send + 'static) {
        Self::lock_user_data(surface).blockers.push(Box::new(blocker))
    }

    pub fn remove_pre_commit_hook(surface: &WlSurface, hook_id: HookId) {
        Self::lock_user_data(surface)
            .pre_commit_hooks
            .retain(|hook| hook.id != hook_id);
    }

    pub fn remove_post_commit_hook(surface: &WlSurface, hook_id: HookId) {
        Self::lock_user_data(surface)
            .post_commit_hooks
            .retain(|hook| hook.id != hook_id);
    }

    pub fn remove_destruction_hook(surface: &WlSurface, hook_id: HookId) {
        Self::lock_user_data(surface)
            .destruction_hooks
            .retain(|hook| hook.id != hook_id);
    }

    pub fn add_pre_commit_hook(
        surface: &WlSurface,
        hook: impl Fn(&mut dyn Any, &DisplayHandle, &WlSurface) + Send + Sync + 'static,
    ) -> HookId {
        let hook: Hook<CommitHook> = Hook::new(Arc::new(hook));
        let id = hook.id.clone();
        Self::lock_user_data(surface).pre_commit_hooks.push(hook);
        id
    }

    pub fn add_post_commit_hook(
        surface: &WlSurface,
        hook: impl Fn(&mut dyn Any, &DisplayHandle, &WlSurface) + Send + Sync + 'static,
    ) -> HookId {
        let hook: Hook<CommitHook> = Hook::new(Arc::new(hook));
        let id = hook.id.clone();
        Self::lock_user_data(surface).post_commit_hooks.push(hook);
        id
    }

    pub fn add_destruction_hook(
        surface: &WlSurface,
        hook: impl Fn(&mut dyn Any, &WlSurface) + Send + Sync + 'static,
    ) -> HookId {
        let hook: Hook<DestructionHook> = Hook::new(Arc::new(hook));
        let id = hook.id.clone();
        Self::lock_user_data(surface).destruction_hooks.push(hook);
        id
    }

    pub fn invoke_pre_commit_hooks<D: 'static>(state: &mut D, dh: &DisplayHandle, surface: &WlSurface) {
        // don't hold the mutex while the hooks are invoked
        let hooks = Self::lock_user_data(surface).pre_commit_hooks.clone();
        for hook in hooks {
            (hook.cb)(state, dh, surface);
        }
    }

    pub fn invoke_post_commit_hooks<D: 'static>(state: &mut D, dh: &DisplayHandle, surface: &WlSurface) {
        // don't hold the mutex while the hooks are invoked
        let hooks = Self::lock_user_data(surface).post_commit_hooks.clone();
        for hook in hooks {
            (hook.cb)(state, dh, surface);
        }
    }

    fn directly_synchronized(&self) -> bool {
        self.public_data
            .data_map
            .get::<super::handlers::SubsurfaceState>()
            .is_some_and(|s| s.sync.load(Ordering::Acquire))
    }

    pub fn commit<C: CompositorHandler + 'static>(surface: &WlSurface, dh: &DisplayHandle, state: &mut C) {
        let is_sync = is_effectively_sync(surface);
        let children = PrivateSurfaceData::get_children(surface);
        let mut my_data = Self::lock_user_data(surface);
        // A committed constraint can outlive the resource's protocol
        // destructor request, including when the server destroys it directly.
        // Capture its client while the surface is alive; the system backend
        // cannot resolve it from the dead resource during cleanup. Surfaces
        // without blockers pay no hook allocation, and repeated blocked
        // commits share this one wakeup.
        if !my_data.blockers.is_empty() && !my_data.wakes_queue_on_destroy {
            if let Some(client) = surface.client() {
                let hook: Hook<DestructionHook> = Hook::new(Arc::new(move |state, surface| {
                    if let Some(handle) = surface.handle().upgrade() {
                        let state = state.downcast_mut::<C>().unwrap();
                        state
                            .client_compositor_state(&client)
                            .blocker_cleared(state, &handle.into());
                    }
                }));
                my_data.destruction_hooks.push(hook);
                my_data.wakes_queue_on_destroy = true;
            }
        }
        // commit our state
        let current_txid = my_data.current_txid;
        my_data.public_data.cached_state.commit(Some(current_txid), dh);
        let mut update = Update {
            id: current_txid,
            blockers: std::mem::take(&mut my_data.blockers),
            children: Vec::new(),
            schedule: Schedule::Synchronized,
        };
        for child in children {
            let mut data = Self::lock_user_data(&child);
            let Some(latest) = data.synchronized.back_mut() else {
                continue;
            };
            // An earlier dependency still owns this edge until it submits,
            // dies, or the child independently drains its queue on desync.
            if matches!(&latest.schedule, Schedule::Claimed(parent) if parent.upgrade().is_ok_and(|parent| parent.alive()))
            {
                continue;
            }
            if is_sync {
                latest.schedule = Schedule::Claimed(surface.downgrade());
            }
            update.children.push((child.downgrade(), latest.id));
        }
        my_data.current_txid.0 = my_data.current_txid.0.wrapping_add(1);
        if is_sync {
            my_data.synchronized.push_back(update);
        } else {
            // Losing a parent can leave locally queued updates behind.
            // Submit their constraints before this independent successor.
            let earlier = std::mem::take(&mut my_data.synchronized);
            drop(my_data);
            Self::submit(
                earlier.into_iter().chain(std::iter::once(update)),
                surface,
                dh,
                state,
            );
        }
    }

    // wl_surface.commit: on becoming effectively desynchronized, submit
    // committed updates that no parent transaction has taken. Never snapshot
    // pending attributes here. The same transition reaches desync children.
    pub(super) fn desynchronize<C: CompositorHandler + 'static>(
        surface: &WlSurface,
        dh: &DisplayHandle,
        state: &mut C,
    ) {
        let updates = std::mem::take(&mut Self::lock_user_data(surface).synchronized);
        if !updates.is_empty() {
            Self::submit(updates, surface, dh, state);
        }
        for child in Self::get_children(surface) {
            if !Self::lock_user_data(&child).directly_synchronized() {
                Self::desynchronize(&child, dh, state);
            }
        }
    }

    // Transfer every newly reachable synchronized update, retaining
    // its serial and any dependencies of its own until application.
    pub(super) fn take_synchronized(surface: &WlSurface, through: Serial, mut take: impl FnMut(Update)) {
        let mut data = Self::lock_user_data(surface);
        while data.synchronized.front().is_some_and(|u| u.id <= through) {
            take(data.synchronized.pop_front().unwrap());
        }
    }

    fn submit<C: CompositorHandler + 'static>(
        updates: impl IntoIterator<Item = Update>,
        surface: &WlSurface,
        dh: &DisplayHandle,
        state: &mut C,
    ) {
        let Some(client) = surface.client() else { return };
        let transactions = {
            let mut guard = state.client_compositor_state(&client).queue.lock().unwrap();
            let queue = guard.get_or_insert_with(TransactionQueue::default);
            queue.submit(surface, updates)
        };
        // Applying a transaction may re-enter the queue via blocker_cleared.
        for transaction in transactions {
            transaction.apply(dh, state)
        }
    }

    /// Checks if the first surface is an ancestor of the second
    pub fn is_ancestor(a: &WlSurface, b: &WlSurface) -> bool {
        let b_guard = Self::lock_user_data(b);
        if let Some(parent) = b_guard
            .subsurface
            .as_ref()
            .and_then(|association| association.parent.as_ref())
        {
            if parent.id() == a.id() {
                true
            } else {
                let parent = parent.clone();
                std::mem::drop(b_guard);
                Self::is_ancestor(a, &parent)
            }
        } else {
            false
        }
    }

    /// Sets the parent of a surface
    ///
    /// Fails without changing the child if the parent is invalid or the child
    /// has a conflicting role or an existing subsurface interface.
    pub(super) fn set_parent(
        child: &WlSurface,
        parent: &WlSurface,
        init_role: impl FnOnce() -> WlSubsurface,
    ) -> Result<WlSubsurface, SetParentError> {
        // debug_assert!(child.as_ref().is_alive());
        // debug_assert!(parent.as_ref().is_alive());

        // ensure the child is not the parent itself or its ancestor
        if child == parent || Self::is_ancestor(child, parent) {
            return Err(SetParentError::BadParent);
        }

        // change child's parent
        let role = {
            let mut child_guard = Self::lock_user_data(child);
            // if surface already has a role, it cannot become a subsurface
            if child_guard.public_data.role.is_some() && child_guard.public_data.role != Some(SUBSURFACE_ROLE)
            {
                return Err(SetParentError::AlreadyHasRole);
            }
            // An orphan still has its existing wl_subsurface interface;
            // another get_subsurface must wait for that interface's destroy.
            if child_guard.subsurface.is_some() {
                return Err(SetParentError::AlreadyHasRole);
            }
            child_guard.public_data.role = Some(SUBSURFACE_ROLE);
            let role = init_role();
            child_guard.subsurface = Some(SubsurfaceAssociation {
                role_id: role.id(),
                parent: Some(parent.clone()),
            });
            role
        };
        // register child to new parent
        Self::lock_user_data(parent).children.push(child.clone());

        Ok(role)
    }

    /// Remove a pre-existing parent of this child
    ///
    /// Does nothing if it has no parent
    pub fn unset_parent(child: &WlSurface) {
        let association = Self::lock_user_data(child).subsurface.take();
        if let Some(association) = association {
            Self::unlink_parent(child, association.parent, &association.role_id);
        }
    }

    /// Remove only the association owned by this role, including an orphan.
    pub(super) fn unset_subsurface(child: &WlSurface, role: &WlSubsurface) -> bool {
        let mut data = Self::lock_user_data(child);
        if !data
            .subsurface
            .as_ref()
            .is_some_and(|association| association.role_id == role.id())
        {
            return false;
        }
        let association = data.subsurface.take().unwrap();
        drop(data);
        Self::unlink_parent(child, association.parent, &association.role_id);
        true
    }

    fn unlink_parent(child: &WlSurface, old_parent: Option<WlSurface>, role_id: &ObjectId) {
        // unregister from our parent
        if let Some(old_parent) = old_parent {
            let mut parent = Self::lock_user_data(&old_parent);
            parent.children.retain(|c| c.id() != child.id());
            remove_child_metadata(role_id, &parent.public_data);
        }
    }

    /// Retrieve the parent surface (if any) of this surface
    pub fn get_parent(child: &WlSurface) -> Option<WlSurface> {
        Self::lock_user_data(child)
            .subsurface
            .as_ref()
            .and_then(|association| association.parent.clone())
    }

    pub(super) fn owns_subsurface(child: &WlSurface, role: &WlSubsurface) -> bool {
        Self::lock_user_data(child)
            .subsurface
            .as_ref()
            .is_some_and(|association| association.role_id == role.id())
    }

    /// An interface may outlive its parent, or belong to a historical snapshot.
    pub(super) fn subsurface_parent(child: &WlSurface, role: &WlSubsurface) -> Option<WlSurface> {
        Self::lock_user_data(child)
            .subsurface
            .as_ref()
            .filter(|association| association.role_id == role.id())
            .and_then(|association| association.parent.clone())
    }

    /// Retrieve the children surface (if any) of this surface
    pub fn get_children(parent: &WlSurface) -> Vec<WlSurface> {
        Self::lock_user_data(parent).children.clone()
    }

    /// Reorders a surface relative to one of its sibling
    ///
    /// Fails if `relative_to` is not a sibling or parent of `surface`.
    pub fn reorder(surface: &WlSurface, to: Location, relative_to: &WlSurface) -> Result<(), ()> {
        let parent = Self::get_parent(surface).ok_or(())?;
        Self::with_states(&parent, |states| {
            states
                .cached_state
                .get::<ChildOrder>()
                .pending()
                .reorder(surface, to, relative_to, &parent)
        })
    }
}

impl PrivateSurfaceData {
    /// Access sequentially the attributes associated with a surface tree,
    /// in a depth-first order.
    ///
    /// Note that an internal lock is taken during access of this data,
    /// so the tree cannot be manipulated at the same time.
    ///
    /// The first callback determines if this node children should be processed or not.
    ///
    /// The second actually does the processing, being called on children in display depth
    /// order.
    ///
    /// The third is called once all the children of a node has been processed (including itself), only if the first
    /// returned `DoChildren`, and gives an opportunity to early stop
    pub fn map_tree<F1, F2, F3, T>(
        surface: &WlSurface,
        initial: &T,
        mut filter: F1,
        mut processor: F2,
        mut post_filter: F3,
        reverse: bool,
    ) where
        F1: FnMut(&WlSurface, &SurfaceData, &T) -> TraversalAction<T>,
        F2: FnMut(&WlSurface, &SurfaceData, &T),
        F3: FnMut(&WlSurface, &SurfaceData, &T) -> bool,
    {
        Self::map(
            surface,
            initial,
            &mut filter,
            &mut processor,
            &mut post_filter,
            reverse,
            None,
        );
    }

    // helper function for map_tree
    fn map<F1, F2, F3, T>(
        surface: &WlSurface,
        initial: &T,
        filter: &mut F1,
        processor: &mut F2,
        post_filter: &mut F3,
        reverse: bool,
        parent: Option<(&WlSurface, &ObjectId)>,
    ) -> bool
    where
        F1: FnMut(&WlSurface, &SurfaceData, &T) -> TraversalAction<T>,
        F2: FnMut(&WlSurface, &SurfaceData, &T),
        F3: FnMut(&WlSurface, &SurfaceData, &T) -> bool,
    {
        let data_guard = &mut *Self::lock_user_data(surface);
        if parent.is_some_and(|(parent, role)| {
            !data_guard.subsurface.as_ref().is_some_and(|association| {
                association.parent.as_ref() == Some(parent) && &association.role_id == role
            })
        }) {
            return true;
        }
        // call the filter on ourselves
        match filter(surface, &data_guard.public_data, initial) {
            TraversalAction::DoChildren(t) => {
                // Detached children disappear immediately, so an empty
                // association list also means no applied child can remain.
                // Keep this common leaf path free of cache lookups.
                if data_guard.children.is_empty() {
                    processor(surface, &data_guard.public_data, initial);
                    return post_filter(surface, &data_guard.public_data, initial);
                }
                let mut order = data_guard.public_data.cached_state.get::<ChildOrder>();
                let children = &order.current().children;
                for index in 0..children.len() {
                    let entry = &children[if reverse {
                        children.len() - 1 - index
                    } else {
                        index
                    }];
                    if let Some(entry) = entry {
                        // Backend destruction can precede its deferred callback.
                        if !entry.role.is_alive() {
                            continue;
                        }
                        let Some(data) = entry.data.upgrade() else {
                            continue;
                        };
                        let child = data.udata.surface();
                        let role_id = entry.role.id();
                        if !Self::map(
                            child,
                            &t,
                            filter,
                            processor,
                            post_filter,
                            reverse,
                            Some((surface, &role_id)),
                        ) {
                            return false;
                        }
                    } else {
                        processor(surface, &data_guard.public_data, initial);
                    }
                }
                post_filter(surface, &data_guard.public_data, initial)
            }
            TraversalAction::SkipChildren => {
                // still process ourselves
                processor(surface, &data_guard.public_data, initial);
                true
            }
            TraversalAction::Break => false,
        }
    }
}

/// The latest surface state suggest by wl_compositor `v6` events.
#[derive(Debug)]
pub struct SuggestedSurfaceState {
    /// Latest scale sent via `wl_surface::preferred_buffer_scale`.
    pub scale: i32,
    /// Latest transform sent via `wl_surface::preferred_buffer_transform`.
    pub transform: Transform,
}

impl Default for SuggestedSurfaceState {
    fn default() -> Self {
        Self {
            scale: 1,
            transform: Transform::Normal,
        }
    }
}
