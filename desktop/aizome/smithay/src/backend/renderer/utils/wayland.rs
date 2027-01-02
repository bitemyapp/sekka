#[cfg(feature = "backend_drm")]
use crate::wayland::drm_syncobj::{DrmSyncPoint, DrmSyncobjCachedState};
use crate::{
    backend::renderer::{
        buffer_dimensions, buffer_has_alpha, element::RenderElement, ContextId, ErasedContextId, ImportAll,
        Renderer, Texture,
    },
    utils::{Buffer as BufferCoord, Coordinate, Logical, Physical, Point, Rectangle, Scale, Size, Transform},
    wayland::{
        compositor::{
            self, add_destruction_hook, is_sync_subsurface, with_surface_tree_downward,
            with_surface_tree_upward, AttachedBuffer, BufferAssignment, Damage, RectangleKind,
            SubsurfaceCachedState, SurfaceAttributes, SurfaceData, TraversalAction,
        },
        viewporter,
    },
};

use std::{
    any::Any,
    collections::{hash_map::Entry, HashMap},
    sync::{Arc, Mutex},
};

use super::{CommitCounter, DamageBag, DamageSet, DamageSnapshot, SurfaceView};
use tracing::{error, instrument, warn};
use wayland_server::protocol::{wl_buffer::WlBuffer, wl_surface::WlSurface};

/// Type stored in WlSurface states data_map
///
/// ```rs
/// compositor::with_states(surface, |states| {
///     let data = states.data_map.get::<RendererSurfaceStateUserData>();
/// });
/// ```
pub type RendererSurfaceStateUserData = Mutex<RendererSurfaceState>;

/// Surface state for rendering related data
#[derive(Default, Debug)]
pub struct RendererSurfaceState {
    pub(crate) buffer_dimensions: Option<Size<i32, BufferCoord>>,
    pub(crate) buffer_scale: i32,
    pub(crate) buffer_transform: Transform,
    pub(crate) buffer_has_alpha: Option<bool>,
    buffer: SurfaceBuffer,
    pub(crate) damage: DamageBag<i32, BufferCoord>,
    pub(crate) renderer_seen: HashMap<ErasedContextId, CommitCounter>,
    pub(crate) textures: HashMap<ErasedContextId, Box<dyn Any>>,
    pub(crate) surface_view: Option<SurfaceView>,
    pub(crate) opaque_regions: Vec<Rectangle<i32, Logical>>,
}

/// SAFETY: Only thing unsafe here is the `Box<dyn Any>`, which are the textures.
/// Those are guarded by our Renderers handling thread-safety and the `ContextId`.
/// Theoretically a renderer could be thread-safe, but its texture type isn't, but that is **very** theoretical.
unsafe impl Send for RendererSurfaceState {}
unsafe impl Sync for RendererSurfaceState {}

#[derive(Default, Debug)]
enum SurfaceBuffer {
    #[default]
    Unmapped,
    Retained {
        buffer: Buffer,
        // After a transient upload failure, only this exact copying
        // context may finish the transfer during a later draw.
        retry: Option<ErasedContextId>,
    },
    // The renderer owns all pixels. Never offer the old wl_buffer for
    // reimport, direct scanout, or a software cursor-plane copy.
    CopiedShm,
}

#[derive(Debug)]
struct InnerBuffer {
    buffer: AttachedBuffer,
    #[cfg(feature = "backend_drm")]
    acquire_point: Option<DrmSyncPoint>,
    #[cfg(feature = "backend_drm")]
    release_point: Option<DrmSyncPoint>,
}

impl Drop for InnerBuffer {
    #[inline]
    fn drop(&mut self) {
        #[cfg(feature = "backend_drm")]
        if let Some(release_point) = self.release_point.take() {
            compositor::defer_buffer_release(&self.buffer, release_point);
        }
    }
}

/// A wayland buffer
#[derive(Debug, Clone)]
pub struct Buffer {
    inner: Arc<InnerBuffer>,
}

impl Buffer {
    /// Create a buffer with implicit sync
    pub fn with_implicit(buffer: WlBuffer) -> Self {
        Self::from_attachment(AttachedBuffer::pending(buffer).commit())
    }

    fn from_attachment(buffer: AttachedBuffer) -> Self {
        Self {
            inner: Arc::new(InnerBuffer {
                buffer,
                #[cfg(feature = "backend_drm")]
                acquire_point: None,
                #[cfg(feature = "backend_drm")]
                release_point: None,
            }),
        }
    }

    /// Create a buffer with explicit acquire and release sync points
    #[cfg(feature = "backend_drm")]
    pub fn with_explicit(buffer: WlBuffer, acquire_point: DrmSyncPoint, release_point: DrmSyncPoint) -> Self {
        Self {
            inner: Arc::new(InnerBuffer {
                buffer: AttachedBuffer::pending(buffer).commit(),
                acquire_point: Some(acquire_point),
                release_point: Some(release_point),
            }),
        }
    }

    #[cfg(feature = "backend_drm")]
    #[allow(dead_code)]
    pub(crate) fn acquire_point(&self) -> Option<&DrmSyncPoint> {
        self.inner.acquire_point.as_ref()
    }
}

impl std::ops::Deref for Buffer {
    type Target = WlBuffer;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.inner.buffer
    }
}

impl PartialEq<WlBuffer> for Buffer {
    #[inline]
    fn eq(&self, other: &WlBuffer) -> bool {
        *self.inner.buffer == *other
    }
}

impl PartialEq<WlBuffer> for &Buffer {
    #[inline]
    fn eq(&self, other: &WlBuffer) -> bool {
        *self.inner.buffer == *other
    }
}

mod sealed {
    pub trait CopiesShm {}

    #[cfg(feature = "renderer_gl")]
    impl CopiesShm for crate::backend::renderer::gles::GlesRenderer {}

    #[cfg(feature = "renderer_multi")]
    use crate::backend::renderer::multigpu::{ApiDevice, GraphicsApi, MultiRenderer};

    #[cfg(feature = "renderer_multi")]
    impl<R: GraphicsApi, T: GraphicsApi> CopiesShm for MultiRenderer<'_, '_, R, T> where
        <R::Device as ApiDevice>::Renderer: CopiesShm
    {
    }
}

/// An SHM import that leaves no references to the client's pixels.
/// Only renderers audited here can implement this. Pixman aliases SHM.
pub trait CopyShm: sealed::CopiesShm + crate::backend::renderer::ImportMemWl {}
impl<R: sealed::CopiesShm + crate::backend::renderer::ImportMemWl> CopyShm for R {}

/// A single opportunity to replace client storage with an independent
/// texture. Dropping this request or failing to import retains the buffer.
#[derive(Debug)]
pub struct ShmUpload<'a> {
    buffer: &'a WlBuffer,
    retry: &'a mut Option<ErasedContextId>,
    states: &'a SurfaceData,
    damage: &'a DamageBag<i32, BufferCoord>,
    renderer_seen: &'a mut HashMap<ErasedContextId, CommitCounter>,
    textures: &'a mut HashMap<ErasedContextId, Box<dyn Any>>,
}

impl ShmUpload<'_> {
    /// Copy into the context that will draw the surface. After success,
    /// other contexts cannot import this commit from client storage.
    pub fn copy<R: CopyShm>(self, renderer: &mut R) -> Result<(), R::Error>
    where
        R::TextureId: 'static,
    {
        let context = renderer.context_id().erased();
        let damage = self
            .damage
            .damage_since(self.renderer_seen.get(&context).copied());
        // Empty damage requests a full upload from the GLES SHM importer.
        let texture = match renderer.import_shm_buffer(
            self.buffer,
            Some(self.states),
            damage.as_deref().unwrap_or(&[]),
        ) {
            Ok(texture) => texture,
            Err(error) => {
                *self.retry = Some(context);
                return Err(error);
            }
        };
        self.textures.insert(context.clone(), Box::new(texture));
        self.renderer_seen.insert(context, self.damage.current_commit());
        Ok(())
    }
}

impl RendererSurfaceState {
    #[profiling::function]
    fn update_buffer(&mut self, states: &SurfaceData, visible: bool, upload: &mut impl FnMut(ShmUpload<'_>)) {
        let mut new_shm = None;
        #[cfg(feature = "backend_drm")]
        // Implicit-only surfaces need no syncobj cache or empty snapshot
        // on every commit. Once installed, its permanent hook creates it.
        let mut syncobj_guard = states
            .cached_state
            .has::<DrmSyncobjCachedState>()
            .then(|| states.cached_state.get::<DrmSyncobjCachedState>());

        let mut guard = states.cached_state.get::<SurfaceAttributes>();
        let attrs = guard.current();

        let new_buffer = matches!(attrs.buffer, Some(BufferAssignment::NewBuffer(_)));
        match attrs.buffer.take() {
            Some(BufferAssignment::NewBuffer(buffer)) => {
                let dimensions = buffer_dimensions(&buffer);
                // A size change invalidates the coordinate space of old
                // damage. A non-SHM import can advance renderer_seen without
                // updating the context's cached SHM texture.
                if self.is_mapped()
                    && (self.buffer_dimensions != dimensions || self.is_shm() != buffer.is_shm())
                {
                    self.damage.reset();
                }
                self.buffer_dimensions = dimensions;
                if self.buffer_dimensions.is_none() {
                    // This results in us rendering nothing (can happen e.g. for failed egl-buffer-calls),
                    // but it is better than crashing the compositor for a bad buffer
                    self.reset();
                    #[cfg(feature = "backend_drm")]
                    {
                        if let Some(syncobj) = syncobj_guard.as_mut() {
                            *syncobj.current() = DrmSyncobjCachedState::default();
                        }
                    }
                    return;
                }
                self.buffer_has_alpha = buffer_has_alpha(&buffer);
                self.buffer_scale = attrs.buffer_scale;
                self.buffer_transform = attrs.buffer_transform.into();

                if buffer.is_shm() {
                    #[cfg(feature = "backend_drm")]
                    {
                        if let Some(syncobj) = syncobj_guard.as_mut() {
                            *syncobj.current() = DrmSyncobjCachedState::default();
                        }
                    }
                    new_shm = Some(buffer);
                } else {
                    #[cfg(feature = "backend_drm")]
                    let (acquire_point, release_point) = syncobj_guard
                        .as_mut()
                        .map(|syncobj| syncobj.current().take_points(&buffer))
                        .unwrap_or_default();
                    self.buffer = SurfaceBuffer::Retained {
                        retry: None,
                        buffer: Buffer {
                            inner: Arc::new(InnerBuffer {
                                buffer,
                                #[cfg(feature = "backend_drm")]
                                acquire_point,
                                #[cfg(feature = "backend_drm")]
                                release_point,
                            }),
                        },
                    };
                }

                self.textures.clear();
            }
            Some(BufferAssignment::Removed) => {
                #[cfg(feature = "backend_drm")]
                {
                    if let Some(syncobj) = syncobj_guard.as_mut() {
                        *syncobj.current() = DrmSyncobjCachedState::default();
                    }
                }
                self.reset();
                return;
            }
            None => {}
        };

        let Some(buffer_dimensions) = self.buffer_dimensions else {
            // nothing to be done without a buffer
            return;
        };

        let surface_size = buffer_dimensions.to_logical(self.buffer_scale, self.buffer_transform);
        let surface_view = SurfaceView::from_states(states, surface_size, attrs.client_scale);
        let surface_view_changed = self.surface_view.replace(surface_view) != Some(surface_view);

        // if we received a new buffer also process the attached damage
        if new_buffer {
            let buffer_damage = attrs.damage.drain(..).flat_map(|dmg| {
                match dmg {
                    Damage::Buffer(rect) => rect,
                    Damage::Surface(rect) => surface_view.rect_to_local(rect).to_i32_up().to_buffer(
                        self.buffer_scale,
                        self.buffer_transform,
                        &surface_size,
                    ),
                }
                .intersection(Rectangle::from_size(buffer_dimensions))
            });
            self.damage.add(buffer_damage);
        }

        // if the buffer or our view changed rebuild our opaque regions
        if new_buffer || surface_view_changed {
            self.opaque_regions.clear();
            if !self.buffer_has_alpha.unwrap_or(true) {
                self.opaque_regions.push(Rectangle::from_size(surface_view.dst))
            } else if let Some(region_attributes) = &attrs.opaque_region {
                let opaque_regions = region_attributes
                    .rects
                    .iter()
                    .map(|(kind, rect)| {
                        let dest_size = surface_view.dst;

                        let rect_constrained_loc = rect.loc.constrain(Rectangle::from_size(dest_size));
                        let rect_clamped_size = rect
                            .size
                            .clamp((0, 0), (dest_size.to_point() - rect_constrained_loc).to_size());

                        let rect = Rectangle::new(rect_constrained_loc, rect_clamped_size);

                        (kind, rect)
                    })
                    .fold(
                        std::mem::take(&mut self.opaque_regions),
                        |mut new_regions, (kind, rect)| {
                            match kind {
                                RectangleKind::Add => {
                                    let added_regions = rect.subtract_rects(
                                        new_regions
                                            .iter()
                                            .filter(|region| region.overlaps_or_touches(rect))
                                            .copied(),
                                    );
                                    new_regions.extend(added_regions);
                                }
                                RectangleKind::Subtract => {
                                    new_regions =
                                        Rectangle::subtract_rects_many_in_place(new_regions, [rect]);
                                }
                            }

                            new_regions
                        },
                    );

                self.opaque_regions = opaque_regions;
            }
        }

        // Release the attribute locks before calling into a renderer.
        drop(guard);
        #[cfg(feature = "backend_drm")]
        drop(syncobj_guard);

        // Try the new attachment on the stack before allocating a shared
        // renderer buffer. Also offer a previously hidden child on remap.
        let mut retry = None;
        let candidate = new_shm.as_ref().or_else(|| match &self.buffer {
            SurfaceBuffer::Retained { buffer, .. } if buffer.inner.buffer.is_shm() => {
                Some(&buffer.inner.buffer)
            }
            _ => None,
        });
        if let Some(buffer) = candidate.filter(|_| visible && self.textures.is_empty()) {
            upload(ShmUpload {
                buffer,
                retry: &mut retry,
                states,
                damage: &self.damage,
                renderer_seen: &mut self.renderer_seen,
                textures: &mut self.textures,
            });
            // Only ShmUpload::copy can populate the empty cache here.
            if !self.textures.is_empty() {
                self.buffer = SurfaceBuffer::CopiedShm;
                return;
            }
        }
        if let Some(buffer) = new_shm {
            // Overlapping reads of the same client storage can share the
            // existing renderer handle. Dropping this read leaves it busy.
            if !self.buffer().is_some_and(|held| held == *buffer) {
                self.buffer = SurfaceBuffer::Retained {
                    buffer: Buffer::from_attachment(buffer),
                    retry,
                };
                return;
            }
        }
        if let SurfaceBuffer::Retained { retry: previous, .. } = &mut self.buffer {
            *previous = retry;
        }
    }

    /// Get the current commit position of this surface
    ///
    /// The position should be saved after calling [`damage_since`](RendererSurfaceState::damage_since) and
    /// provided as the commit in the next call.
    pub fn current_commit(&self) -> CommitCounter {
        self.damage.current_commit()
    }

    /// Gets the damage since the last commit
    ///
    /// If either the commit is `None` or the commit is too old
    /// the whole buffer will be returned as damage.
    pub fn damage_since(&self, commit: Option<CommitCounter>) -> DamageSet<i32, BufferCoord> {
        Self::buffer_damage(&self.damage, self.buffer_dimensions, commit)
    }

    fn buffer_damage(
        damage: &DamageBag<i32, BufferCoord>,
        dimensions: Option<Size<i32, BufferCoord>>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, BufferCoord> {
        damage.damage_since(commit).unwrap_or_else(|| {
            dimensions
                .as_ref()
                .map(|size| DamageSet::from_slice(&[Rectangle::from_size(*size)]))
                .unwrap_or_default()
        })
    }

    /// Gets the current damage of this surface
    pub fn damage(&self) -> DamageSnapshot<i32, BufferCoord> {
        self.damage.snapshot()
    }

    /// Returns the logical size of the current attached buffer
    pub fn buffer_size(&self) -> Option<Size<i32, Logical>> {
        self.buffer_dimensions
            .as_ref()
            .map(|dim| dim.to_logical(self.buffer_scale, self.buffer_transform))
    }

    /// Returns the scale of the current attached buffer
    pub fn buffer_scale(&self) -> i32 {
        self.buffer_scale
    }

    /// Returns the transform of the current attached buffer
    pub fn buffer_transform(&self) -> Transform {
        self.buffer_transform
    }

    /// Returns the logical size of the surface.
    ///
    /// Note: The surface size may not be equal to the buffer size in case
    /// a viewport has been attached to the surface.
    pub fn surface_size(&self) -> Option<Size<i32, Logical>> {
        self.surface_view.map(|view| view.dst)
    }

    /// Whether this surface has content, including an independent SHM copy.
    pub fn is_mapped(&self) -> bool {
        !matches!(self.buffer, SurfaceBuffer::Unmapped)
    }

    /// Whether the current content came from wl_shm.
    pub fn is_shm(&self) -> bool {
        match &self.buffer {
            SurfaceBuffer::Unmapped => false,
            SurfaceBuffer::CopiedShm => true,
            SurfaceBuffer::Retained { buffer, .. } => buffer.inner.buffer.is_shm(),
        }
    }

    /// Get the client storage, if still retained. Use [Self::is_mapped]
    /// to check for surface content.
    pub fn buffer(&self) -> Option<&Buffer> {
        match &self.buffer {
            SurfaceBuffer::Retained { buffer, .. } => Some(buffer),
            _ => None,
        }
    }

    /// Gets a reference to the texture for the specified renderer context
    pub fn texture<T>(&self, id: ContextId<T>) -> Option<&T>
    where
        T: Texture + 'static,
    {
        self.textures.get(&id.erased()).and_then(|e| e.downcast_ref())
    }

    /// Gets the opaque regions of this surface
    pub fn opaque_regions(&self) -> Option<&[Rectangle<i32, Logical>]> {
        // If the surface is unmapped there can be no opaque regions
        self.surface_size()?;

        // To make it easier for upstream, but to no re-allocate a
        // new vec if the opaque regions change for return None
        // on empty regions
        if self.opaque_regions.is_empty() {
            return None;
        }

        Some(&self.opaque_regions[..])
    }

    /// Gets the [`SurfaceView`] of this surface
    pub fn view(&self) -> Option<SurfaceView> {
        self.surface_view
    }

    fn reset(&mut self) {
        self.buffer_dimensions = None;
        self.buffer = SurfaceBuffer::Unmapped;
        self.textures.clear();
        self.damage.reset();
        self.surface_view = None;
        self.buffer_has_alpha = None;
        self.opaque_regions.clear();
    }
}

/// Handler to let smithay take over buffer management.
///
/// Needs to be called first on the commit-callback of
/// [`crate::wayland::compositor::CompositorHandler::commit`].
///
/// Consumes the buffer of [`SurfaceAttributes`], the buffer will
/// not be accessible anymore, but [`draw_render_elements`] and other
/// `draw_*` helpers of the [desktop module](`crate::desktop`) will
/// become usable for surfaces handled this way.
#[profiling::function]
pub fn on_commit_buffer_handler<D: 'static>(surface: &WlSurface) {
    if !is_sync_subsurface(surface) {
        on_commit_buffer_handler_with_shm::<D>(surface, |_| {});
    }
}

/// Call once for the transaction root, offering mapped SHM reads to a single
/// drawing context. The callback runs under the surface lock and must not
/// re-enter the surface tree. Within this traversal, unmapped ancestors keep their
/// descendants' reads until a later commit maps the tree or replaces their
/// content. A desynchronized child's own commit starts a separate traversal.
pub fn on_commit_buffer_handler_with_shm<D: 'static>(
    surface: &WlSurface,
    mut upload: impl FnMut(ShmUpload<'_>),
) {
    let mut new_surfaces = Vec::new();
    with_surface_tree_upward(
        surface,
        true,
        |surf, states, visible| {
            if states
                .data_map
                .insert_if_missing_threadsafe(|| Mutex::new(RendererSurfaceState::default()))
            {
                new_surfaces.push(surf.clone());
            }
            let mut data = states
                .data_map
                .get::<RendererSurfaceStateUserData>()
                .unwrap()
                .lock()
                .unwrap();
            data.update_buffer(states, *visible, &mut upload);
            TraversalAction::DoChildren(*visible && data.is_mapped())
        },
        |_, _, _| {},
        |_, _, _| true,
    );
    for surf in &new_surfaces {
        add_destruction_hook(surf, |_: &mut D, surface| {
            // We reset the state on destruction before the user_data is dropped
            // to prevent a deadlock which can happen if we try to send a buffer
            // release during drop. This also enables us to free resources earlier
            // like the stored textures
            compositor::with_states(surface, |data| {
                if let Some(mut state) = data
                    .data_map
                    .get::<RendererSurfaceStateUserData>()
                    .map(|s| s.lock().unwrap())
                {
                    state.reset();
                }
            });
        });
    }
}

impl SurfaceView {
    fn from_states(states: &SurfaceData, surface_size: Size<i32, Logical>, client_scale: f64) -> SurfaceView {
        viewporter::ensure_viewport_valid(states, surface_size);
        let mut viewport_state = states.cached_state.get::<viewporter::ViewportCachedState>();
        let viewport = viewport_state.current();

        let src = viewport
            .src
            .unwrap_or_else(|| Rectangle::from_size(surface_size.to_f64()));
        let dst = viewport.size().unwrap_or(
            surface_size
                .to_f64()
                .to_client(1.)
                .to_logical(client_scale)
                .to_i32_round(),
        );
        let offset = if states.role == Some("subsurface") {
            states
                .cached_state
                .get::<SubsurfaceCachedState>()
                .current()
                .location
        } else {
            Default::default()
        };
        SurfaceView { src, dst, offset }
    }

    pub(crate) fn rect_to_global<N>(&self, rect: Rectangle<N, Logical>) -> Rectangle<f64, Logical>
    where
        N: Coordinate,
    {
        let scale = self.scale();
        let mut rect = rect.to_f64();
        rect.loc -= self.src.loc;
        rect.upscale(scale)
    }

    pub(crate) fn rect_to_local<N>(&self, rect: Rectangle<N, Logical>) -> Rectangle<f64, Logical>
    where
        N: Coordinate,
    {
        let scale = self.scale();
        let mut rect = rect.to_f64().downscale(scale);
        rect.loc += self.src.loc;
        rect
    }

    fn scale(&self) -> Scale<f64> {
        Scale::from((
            self.dst.w as f64 / self.src.size.w,
            self.dst.h as f64 / self.src.size.h,
        ))
    }
}

/// Access the buffer related states associated to this surface
///
/// Calls [`compositor::with_states`] internally.
///
/// Returns `None`, if there never was a commit processed through `on_commit_buffer_handler`.
pub fn with_renderer_surface_state<F, T>(surface: &WlSurface, cb: F) -> Option<T>
where
    F: FnOnce(&mut RendererSurfaceState) -> T,
{
    compositor::with_states(surface, |states| {
        let data = states.data_map.get::<RendererSurfaceStateUserData>()?;
        Some(cb(&mut data.lock().unwrap()))
    })
}

/// Imports buffers of a surface using a given [`Renderer`]
///
/// This (or `import_surface_tree`) need to be called before`draw_render_elements`, if used later.
///
/// Note: This will do nothing, if you are not using
/// [`crate::backend::renderer::utils::on_commit_buffer_handler`]
/// to let smithay handle buffer management.
#[instrument(level = "trace", skip_all)]
#[profiling::function]
pub fn import_surface<R>(renderer: &mut R, states: &SurfaceData) -> Result<(), R::Error>
where
    R: Renderer + ImportAll,
    R::TextureId: 'static,
{
    let Some(data) = states.data_map.get::<RendererSurfaceStateUserData>() else {
        return Ok(());
    };
    let mut guard = data.lock().unwrap();
    let data = &mut *guard;
    let SurfaceBuffer::Retained { buffer, retry } = &mut data.buffer else {
        return Ok(());
    };
    let context = renderer.context_id().erased();
    let Entry::Vacant(slot) = data.textures.entry(context.clone()) else {
        return Ok(());
    };
    if matches!(
        crate::backend::renderer::buffer_type(buffer),
        Some(crate::backend::renderer::BufferType::SinglePixel)
    ) {
        return Ok(());
    }

    let damage = RendererSurfaceState::buffer_damage(
        &data.damage,
        data.buffer_dimensions,
        data.renderer_seen.get(&context).copied(),
    );
    match renderer.import_buffer(buffer, Some(states), &damage) {
        Some(Ok(texture)) => {
            slot.insert(Box::new(texture));
            // ImportAll dispatches SHM to the same ImportMemWl implementation.
            // A different context cancels the single-context permission.
            if retry.take().as_ref() == Some(&context) {
                data.buffer = SurfaceBuffer::CopiedShm;
            }
            data.renderer_seen.insert(context, data.current_commit());
        }
        Some(Err(err)) => {
            warn!("Error loading buffer: {}", err);
            return Err(err);
        }
        None => error!("Unknown buffer format for: {:?}", buffer),
    }

    Ok(())
}

/// Imports buffers of a surface and its subsurfaces using a given [`Renderer`].
///
/// This (or `import_surface`) need to be called before `draw_render_elements`, if used later.
///
/// Note: This will do nothing, if you are not using
/// [`crate::backend::renderer::utils::on_commit_buffer_handler`]
/// to let smithay handle buffer management.
#[instrument(level = "trace", skip_all)]
#[profiling::function]
pub fn import_surface_tree<R>(renderer: &mut R, surface: &WlSurface) -> Result<(), R::Error>
where
    R: Renderer + ImportAll,
    R::TextureId: 'static,
{
    let scale = 1.0;
    let location: Point<f64, Physical> = (0.0, 0.0).into();

    let mut result = Ok(());
    with_surface_tree_downward(
        surface,
        location,
        |_surface, states, location| {
            let mut location = *location;
            // Import a new buffer if necessary
            if let Err(err) = import_surface(renderer, states) {
                result = Err(err);
            }

            if let Some(data) = states.data_map.get::<RendererSurfaceStateUserData>() {
                let mut data_ref = data.lock().unwrap();
                let data = &mut *data_ref;
                // Now, should we be drawn ?
                if data.textures.contains_key(&renderer.context_id().erased()) {
                    // if yes, also process the children
                    let surface_view = data.surface_view.unwrap();
                    location += surface_view.offset.to_f64().to_physical(scale);
                    TraversalAction::DoChildren(location)
                } else {
                    // we are not displayed, so our children are neither
                    TraversalAction::SkipChildren
                }
            } else {
                // we are not displayed, so our children are neither
                TraversalAction::SkipChildren
            }
        },
        |_, _, _| {},
        |_, _, _| true,
    );
    result
}

/// Draws the render elements using a given [`Renderer`] and [`Frame`](crate::backend::renderer::Frame)
///
/// - `scale` needs to be equivalent to the fractional scale the rendered result should have.
/// - `location` is the position the surface should be drawn at.
/// - `damage` is the set of regions that should be drawn relative to the same origin as the location.
///
/// Note: This element will render nothing, if you are not using
/// [`crate::backend::renderer::utils::on_commit_buffer_handler`]
/// to let smithay handle buffer management.
#[instrument(level = "trace", skip(frame, scale, elements))]
#[profiling::function]
pub fn draw_render_elements<R, S, E>(
    frame: &mut R::Frame<'_, '_>,
    scale: S,
    elements: &[E],
    damage: &[Rectangle<i32, Physical>],
) -> Result<Option<Vec<Rectangle<i32, Physical>>>, R::Error>
where
    R: Renderer,
    R::TextureId: 'static,
    S: Into<Scale<f64>>,
    E: RenderElement<R>,
{
    let scale = scale.into();

    let mut render_elements: Vec<&E> = Vec::with_capacity(elements.len());
    let mut opaque_regions: Vec<Rectangle<i32, Physical>> = Vec::new();
    let mut render_damage: Vec<Rectangle<i32, Physical>> = Vec::with_capacity(damage.len());

    for element in elements {
        let element_geometry = element.geometry(scale);

        // Then test if the element is completely hidden behind opaque regions
        let is_hidden = element_geometry
            .subtract_rects(opaque_regions.iter().copied())
            .is_empty();

        if is_hidden {
            // No need to draw a completely hidden element
            continue;
        }

        render_damage.extend(Rectangle::subtract_rects_many(
            damage.iter().copied(),
            opaque_regions.iter().copied(),
        ));

        opaque_regions.extend(element.opaque_regions(scale).into_iter().map(|mut region| {
            region.loc += element_geometry.loc;
            region
        }));
        render_elements.insert(0, element);
    }

    // Optimize the damage for rendering
    render_damage.dedup();
    render_damage.retain(|rect| !rect.is_empty());
    // filter damage outside of the output gep and merge overlapping rectangles
    render_damage = render_damage
        .into_iter()
        .fold(Vec::new(), |new_damage, mut rect| {
            // replace with drain_filter, when that becomes stable to reuse the original Vec's memory
            let (overlapping, mut new_damage): (Vec<_>, Vec<_>) = new_damage
                .into_iter()
                .partition(|other| other.overlaps_or_touches(rect));

            for overlap in overlapping {
                rect = rect.merge(overlap);
            }
            new_damage.push(rect);
            new_damage
        });

    if render_damage.is_empty() {
        return Ok(None);
    }

    for element in render_elements.iter() {
        let element_geometry = element.geometry(scale);

        let element_damage = damage
            .iter()
            .filter_map(|d| d.intersection(element_geometry))
            .map(|mut d| {
                d.loc -= element_geometry.loc;
                d
            })
            .collect::<Vec<_>>();

        if element_damage.is_empty() {
            continue;
        }

        element.draw(frame, element.src(), element_geometry, &element_damage, &[])?;
    }

    Ok(Some(render_damage))
}
