//! Frames: the scene for an output (the pointer, the drag icon and the
//! lock screen from the core, everything else from the logic), and the
//! render elements smithay draws, for whichever renderer the backend has.
//!
//! Decorations are solid-colour elements with stable identities and
//! cached label textures, and window surfaces come straight from their
//! buffers, so the damage tracker redraws only what changed: moving a
//! window composites and asks nothing of its client.

use smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement;
use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
use smithay::backend::renderer::element::utils::{CropRenderElement, RelocateRenderElement, RescaleRenderElement};
use smithay::backend::renderer::element::{Element, Kind};
use smithay::backend::renderer::utils::RendererSurfaceStateUserData;
use smithay::backend::renderer::{ImportAll, ImportMem, Renderer};
use smithay::desktop::layer_map_for_output;
use smithay::desktop::utils::bbox_from_surface_tree;
use smithay::input::pointer::{CursorImageStatus, CursorImageSurfaceData};
use smithay::output::Output;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Physical, Point, Rectangle, Scale, Size};
use smithay::wayland::compositor::{TraversalAction, with_states, with_surface_tree_downward};
use smithay::wayland::shell::wlr_layer::Layer;
use tracing::warn;

use crate::WinId;
use crate::blur::BlurRenderer;
use crate::color::math::{TargetSpace, srgb_solid_to_hdr_nits};
use crate::color::pipeline::{ColorElement, ColorRenderer, ColorTransformParams, HdrPresentElement, ThumbElement};
use crate::color::{
    ColorPrimaries, ColorRepresentation, ImageDescription, RenderingIntent, SurfaceColorCached, TransferFunction,
};
use crate::input::Owner;
use crate::scene::{Purpose, Scene, SceneItem};
use crate::state::{Aizome, State};

smithay::backend::renderer::element::render_elements! {
    pub OutputElement<R> where R: ImportAll + ImportMem + BlurRenderer + ColorRenderer;
    Surface = WaylandSurfaceRenderElement<R>,
    ColorSurface = ColorElement<WaylandSurfaceRenderElement<R>>,
    Solid = SolidColorRenderElement,
    Memory = MemoryRenderBufferRenderElement<R>,
    ColorMemory = ColorElement<MemoryRenderBufferRenderElement<R>>,
    Thumb = ThumbElement<R>,
    ColorThumb = ColorElement<ThumbElement<R>>,
    Blur = crate::blur::BlurElement,
    HdrPresent = HdrPresentElement,
}

/// The colour behind everything.
pub fn clear_color(az: &Aizome) -> [f32; 4] {
    if az.lock.is_locked() { [0.0, 0.0, 0.0, 1.0] } else { az.palette.desktop.to_premultiplied_f32() }
}

impl State {
    /// Everything an output shows, front first: the pointer and the drag
    /// icon, then the lock screen while locked, else the recovery overlay
    /// and the logic's scene (or, without a logic, the recovery path's).
    pub fn scene(&mut self, output: &Output, purpose: Purpose) -> Scene {
        self.expire_ghosts();
        let scale = output.current_scale().fractional_scale();
        let mut out: Scene = Vec::new();
        let cursor = match purpose {
            Purpose::Screen => true,
            Purpose::Capture { cursor } => cursor,
        };
        if cursor {
            cursor_items(&mut self.az, output, scale, &mut out);
        }
        // Ctrl+Alt+Del's overlay, above everything (the lock screen too).
        out.extend(crate::recovery::items(&mut self.az, output, scale));
        drag_icon_items(&self.az, output, scale, &mut out);
        if self.az.lock.is_locked() {
            if let Some(lock) = self.az.out.get(output).and_then(|o| o.lock_surface.clone()) {
                out.push(SceneItem::Surface {
                    surface: lock.wl_surface().clone(),
                    loc: (0, 0).into(),
                    alpha: 1.0,
                    kind: Kind::Unspecified,
                });
            }
            return out;
        }
        if self.lg.healthy() {
            let scene = self.lg_call(None, |vt, st| Some((vt.scene)(st, output, purpose)));
            if let Some(scene) = scene {
                out.extend(scene);
                return out;
            }
        }
        crate::fallback::scene(self, output, scale, &mut out);
        out
    }
}

/// Render elements for a scene at an output's scale, targeting SDR sRGB
/// (preserving the zero-overhead fast path when all surfaces are unmanaged sRGB).
pub fn scene_elements<R>(renderer: &mut R, scale: f64, scene: &Scene) -> Vec<OutputElement<R>>
where
    R: Renderer + ImportAll + ImportMem + BlurRenderer + ColorRenderer,
    R::TextureId: Clone + Send + 'static,
{
    scene_elements_for_target(renderer, scale, scene, TargetSpace::SdrSrgb)
}

/// True if `cached` needs colour conversion when targeting `target`.
fn needs_color_transform(cached: &SurfaceColorCached, target: TargetSpace) -> bool {
    match target {
        TargetSpace::HdrLinearBt2020 { .. } => true,
        TargetSpace::SdrSrgb => {
            !cached.representation.is_default() || cached.description.as_ref().is_some_and(|d| !d.is_default_srgb())
        }
    }
}

/// Builds render elements for a surface tree (including subsurfaces), checking
/// each surface's individual `wp_color_management_v1` and
/// `wp_color_representation_v1` state so HDR video subsurfaces inside SDR
/// windows convert independently.
#[allow(clippy::too_many_arguments)]
pub fn surface_tree_elements<R>(
    renderer: &mut R,
    surface: &WlSurface,
    location: Point<i32, Physical>,
    scale: f64,
    alpha: f32,
    kind: Kind,
    target: TargetSpace,
    out: &mut Vec<OutputElement<R>>,
) where
    R: Renderer + ImportAll + ImportMem + BlurRenderer + ColorRenderer,
    R::TextureId: Clone + Send + 'static,
{
    let location = location.to_f64();
    let scale = Scale::from(scale);
    let default_srgb = ImageDescription::srgb();

    with_surface_tree_downward(
        surface,
        location,
        |_, states, location| {
            let mut location = *location;
            if let Some(data) = states.data_map.get::<RendererSurfaceStateUserData>()
                && let Some(view) = data.lock().unwrap().view()
            {
                location += view.offset.to_f64().to_physical(scale);
                return TraversalAction::DoChildren(location);
            }
            TraversalAction::SkipChildren
        },
        |wl, states, location| {
            let mut location = *location;
            let has_view = states
                .data_map
                .get::<RendererSurfaceStateUserData>()
                .and_then(|data| data.lock().unwrap().view())
                .map(|view| {
                    location += view.offset.to_f64().to_physical(scale);
                })
                .is_some();
            if !has_view {
                return;
            }
            let cached = states.cached_state.get::<SurfaceColorCached>().current().clone();
            let convert = needs_color_transform(&cached, target);
            let elem_kind = if convert { Kind::Unspecified } else { kind };
            match WaylandSurfaceRenderElement::from_surface(renderer, wl, states, location, alpha, elem_kind) {
                Ok(Some(elem)) => {
                    if convert {
                        renderer.prepare_color_shaders();
                        let desc = cached.description.as_ref().unwrap_or(&default_srgb);
                        let params = ColorTransformParams::build(desc, cached.intent, cached.representation, target);
                        out.push(OutputElement::ColorSurface(ColorElement::from_surface(
                            elem,
                            params,
                            cached.color_elem_id,
                        )));
                    } else {
                        out.push(OutputElement::Surface(elem));
                    }
                }
                Ok(None) => {}
                Err(err) => warn!("Failed to import surface: {err}"),
            }
        },
        |_, _, _| true,
    );
}

/// Builds render elements for `scene` targeting `target` (either SDR sRGB or
/// Pass 1 HDR Linear BT.2020 cd/m²).
pub fn scene_elements_for_target<R>(
    renderer: &mut R,
    scale: f64,
    scene: &Scene,
    target: TargetSpace,
) -> Vec<OutputElement<R>>
where
    R: Renderer + ImportAll + ImportMem + BlurRenderer + ColorRenderer,
    R::TextureId: Clone + Send + 'static,
{
    let is_hdr = matches!(target, TargetSpace::HdrLinearBt2020 { .. });
    if is_hdr {
        renderer.prepare_color_shaders();
    }
    let srgb_desc = ImageDescription::srgb();
    let srgb_params = is_hdr.then(|| {
        ColorTransformParams::build(&srgb_desc, RenderingIntent::Perceptual, ColorRepresentation::default(), target)
    });

    let mut out: Vec<OutputElement<R>> = Vec::with_capacity(scene.len() + 16);
    for item in scene {
        match item {
            SceneItem::Surface { surface, loc, alpha, kind } => {
                surface_tree_elements(renderer, surface, *loc, scale, *alpha, *kind, target, &mut out);
            }
            SceneItem::Solid(e) => match target {
                TargetSpace::SdrSrgb => out.push(OutputElement::Solid(e.clone())),
                TargetSpace::HdrLinearBt2020 { sdr_brightness, max_luminance } => {
                    let converted = srgb_solid_to_hdr_nits(e.color().components(), sdr_brightness, max_luminance);
                    out.push(OutputElement::Solid(SolidColorRenderElement::new(
                        e.id().clone(),
                        e.geometry(Scale::from(1.0)),
                        e.current_commit(),
                        converted,
                        Kind::Unspecified,
                    )));
                }
            },
            SceneItem::Memory { buffer, loc, alpha, src, size, kind } => {
                let elem_kind = if is_hdr { Kind::Unspecified } else { *kind };
                if let Ok(e) =
                    MemoryRenderBufferRenderElement::from_buffer(renderer, *loc, buffer, *alpha, *src, *size, elem_kind)
                {
                    if let Some(params) = &srgb_params {
                        out.push(OutputElement::ColorMemory(ColorElement::from_memory(e, params.clone())));
                    } else {
                        out.push(OutputElement::Memory(e));
                    }
                }
            }
            SceneItem::Thumb { surface, surface_loc, alpha, k, target: dst_loc, crop } => {
                let mut raw = Vec::new();
                let loc = surface_loc.to_f64();
                let sc = Scale::from(scale);
                with_surface_tree_downward(
                    surface,
                    loc,
                    |_, states, location| {
                        let mut location = *location;
                        if let Some(data) = states.data_map.get::<RendererSurfaceStateUserData>()
                            && let Some(view) = data.lock().unwrap().view()
                        {
                            location += view.offset.to_f64().to_physical(sc);
                            return TraversalAction::DoChildren(location);
                        }
                        TraversalAction::SkipChildren
                    },
                    |wl, states, location| {
                        let mut location = *location;
                        let has_view = states
                            .data_map
                            .get::<RendererSurfaceStateUserData>()
                            .and_then(|data| data.lock().unwrap().view())
                            .map(|view| {
                                location += view.offset.to_f64().to_physical(sc);
                            })
                            .is_some();
                        if !has_view {
                            return;
                        }
                        let cached = states.cached_state.get::<SurfaceColorCached>().current().clone();
                        if let Ok(Some(e)) = WaylandSurfaceRenderElement::from_surface(
                            renderer,
                            wl,
                            states,
                            location,
                            *alpha,
                            Kind::Unspecified,
                        ) {
                            raw.push((e, cached));
                        }
                    },
                    |_, _, _| true,
                );
                for (e, cached) in raw {
                    let e = RescaleRenderElement::from_element(e, Point::from((0, 0)), *k);
                    let e = RelocateRenderElement::from_element(
                        e,
                        *dst_loc,
                        smithay::backend::renderer::element::utils::Relocate::Relative,
                    );
                    let Some(cropped) = CropRenderElement::from_element(e, scale, *crop) else { continue };
                    if needs_color_transform(&cached, target) {
                        renderer.prepare_color_shaders();
                        let desc = cached.description.as_ref().unwrap_or(&srgb_desc);
                        let params = ColorTransformParams::build(desc, cached.intent, cached.representation, target);
                        out.push(OutputElement::ColorThumb(ColorElement::from_thumb(
                            cropped,
                            params,
                            cached.color_elem_id,
                        )));
                    } else {
                        out.push(OutputElement::Thumb(cropped));
                    }
                }
            }
            SceneItem::Blur { surface, loc, output } => {
                if let Some(mut b) = crate::blur::BlurElement::new(surface, *loc, output, scale) {
                    b.hdr = is_hdr;
                    out.push(OutputElement::Blur(b));
                }
            }
        }
    }
    out
}

/// True if an HDR output can safely bypass the two-pass FP16 pipeline and
/// attempt direct primary-plane scanout of a fullscreen matching PQ client.
pub fn hdr_direct_scanout_eligible(az: &Aizome, output: &Output, scene: &Scene) -> bool {
    if az.recovery.is_open()
        || az.lock.is_locked()
        || az.mirror_source(output).is_some()
        || (az.night.current != 0 && az.night.current < aizome_config::compositor::NEUTRAL_K)
    {
        return false;
    }
    let Some(os) = az.out.get(output) else { return false };
    if !os.color.hdr {
        return false;
    }
    let [SceneItem::Surface { surface, loc, alpha, .. }] = scene.as_slice() else {
        return false;
    };
    if *loc != Point::from((0, 0)) || (*alpha - 1.0).abs() > 1e-4 {
        return false;
    }
    let Some(out_px) = az.output_pixels(output) else { return false };
    let scale = output.current_scale().fractional_scale();
    let mut surface_count = 0usize;
    let mut eligible = false;
    with_surface_tree_downward(
        surface,
        (),
        |_, _, _| TraversalAction::DoChildren(()),
        |_, states, _| {
            let Some(data) = states.data_map.get::<RendererSurfaceStateUserData>() else { return };
            let Some(view) = data.lock().unwrap().view() else { return };
            surface_count += 1;
            if surface_count > 1 {
                eligible = false;
                return;
            }
            let sz = view.dst.to_f64().to_physical_precise_round(scale);
            let cached = states.cached_state.get::<SurfaceColorCached>().current().clone();
            let desc_ok = cached.description.as_ref().is_some_and(|d| {
                d.tf == TransferFunction::St2084Pq
                    && d.primaries.approx_eq(&ColorPrimaries::BT2020, 1e-3)
                    && d.effective_max_luminance() <= os.color.capabilities.max_luminance * 1.02
            });
            eligible = sz == out_px && desc_ok && cached.representation.is_default();
        },
        |_, _, _| true,
    );
    surface_count == 1 && eligible
}

/// True if any element in `elements` requires colour shader conversion
/// (used on SDR outputs to suppress direct scanout of HDR/wide-gamut surfaces).
pub fn has_color_converted_elements<R>(elements: &[OutputElement<R>]) -> bool
where
    R: Renderer + ImportAll + ImportMem + BlurRenderer + ColorRenderer,
    R::TextureId: Clone + Send + 'static,
{
    elements.iter().any(|e| {
        matches!(e, OutputElement::ColorSurface(_) | OutputElement::ColorMemory(_) | OutputElement::ColorThumb(_))
    })
}

/// Layer surfaces on one layer of an output (their popups are in the
/// popup layer), front first.
pub fn layer_items(output: &Output, layer: Layer, scale: f64, out: &mut Scene) {
    let map = layer_map_for_output(output);
    for surface in map.layers_on(layer).rev() {
        let Some(geo) = map.layer_geometry(surface) else { continue };
        let loc = geo.loc.to_physical_precise_round(scale);
        out.push(SceneItem::Surface {
            surface: surface.wl_surface().clone(),
            loc,
            alpha: 1.0,
            kind: Kind::Unspecified,
        });
    }
}

/// The popup layer: every window's and layer surface's popups, above them
/// all, newest in front. `skip_windows` leaves windows' popups out (they
/// would be in the wrong place while Desks slide).
pub fn popup_items(az: &Aizome, output: &Output, scale: f64, skip_windows: bool, out: &mut Scene) {
    let geo = az.output_geometry(output);
    for p in az.placed_popups().into_iter().rev() {
        if skip_windows && matches!(p.owner, Owner::Window(_)) {
            continue;
        }
        if !bbox_from_surface_tree(p.popup.wl_surface(), p.loc).overlaps(geo) {
            continue;
        }
        let loc = (p.loc - geo.loc).to_physical_precise_round(scale);
        out.push(SceneItem::Surface {
            surface: p.popup.wl_surface().clone(),
            loc,
            alpha: 1.0,
            kind: Kind::Unspecified,
        });
    }
}

/// A window's surfaces (its toplevel and subsurfaces; popups are in the
/// popup layer), with its content's top-left at `at` (global points).
pub fn window_item(
    az: &Aizome,
    id: WinId,
    at: (f64, f64),
    origin: (f64, f64),
    scale: f64,
    alpha: f32,
) -> Option<SceneItem> {
    let m = az.windows.get(&id)?;
    let geo = m.window.geometry();
    let loc = Point::<f64, Logical>::from((at.0 - geo.loc.x as f64 - origin.0, at.1 - geo.loc.y as f64 - origin.1));
    let loc: Point<i32, Physical> = loc.to_physical_precise_round(scale);
    Some(SceneItem::Surface { surface: m.surface().clone(), loc, alpha, kind: Kind::Unspecified })
}

/// A window's surfaces scaled into a box (overview and switcher
/// thumbnails): the client's current buffers, scaled at composition, never
/// redrawn by the client.
pub fn thumbnail_item(
    az: &Aizome,
    id: WinId,
    dst: (f64, f64, f64, f64),
    origin: (f64, f64),
    scale: f64,
    alpha: f32,
) -> Option<SceneItem> {
    let m = az.windows.get(&id)?;
    let geo = m.window.geometry();
    if geo.size.w <= 0 || geo.size.h <= 0 {
        return None;
    }
    let k = (dst.2 / geo.size.w as f64).min(dst.3 / geo.size.h as f64);
    // Render the surface at its origin, rescale about the origin, then move
    // to the box (centred), cropped to it.
    let surface_loc: Point<i32, Physical> =
        Point::<f64, Logical>::from((-geo.loc.x as f64, -geo.loc.y as f64)).to_physical_precise_round(scale);
    let w = geo.size.w as f64 * k;
    let h = geo.size.h as f64 * k;
    let x = dst.0 + (dst.2 - w) / 2.0;
    let y = dst.1 + (dst.3 - h) / 2.0;
    let target: Point<i32, Physical> =
        Point::<f64, Logical>::from((x - origin.0, y - origin.1)).to_physical_precise_round(scale);
    let crop: Rectangle<i32, Physical> =
        Rectangle::new(target, Size::<f64, Logical>::from((w, h)).to_physical_precise_round(scale));
    Some(SceneItem::Thumb { surface: m.surface().clone(), surface_loc, alpha, k, target, crop })
}

fn cursor_items(az: &mut Aizome, output: &Output, scale: f64, out: &mut Scene) {
    let geo = az.output_geometry(output);
    let pos = az.pointer_pos;
    if !geo.to_f64().contains(pos) {
        return;
    }
    let rel = pos - geo.loc.to_f64();
    let named = match (&az.cursor_override, &az.cursor_status) {
        (Some(icon), _) => Some(icon.name()),
        (None, CursorImageStatus::Hidden) => return,
        (None, CursorImageStatus::Named(icon)) => Some(icon.name()),
        (None, CursorImageStatus::Surface(_)) => None,
    };
    match named {
        Some(name) => {
            let img = az.cursor_theme.get(name, scale.ceil().max(1.0) as u32);
            let loc: Point<i32, Physical> =
                Point::<f64, Logical>::from((rel.x - img.hot.0, rel.y - img.hot.1)).to_physical_precise_round(scale);
            out.push(SceneItem::Memory {
                buffer: img.buffer.clone(),
                loc: loc.to_f64(),
                alpha: None,
                src: None,
                size: Some(img.size),
                kind: Kind::Cursor,
            });
        }
        None => {
            let CursorImageStatus::Surface(surface) = &az.cursor_status else { return };
            let hotspot = with_states(surface, |states| {
                states.data_map.get::<CursorImageSurfaceData>().map(|d| d.lock().unwrap().hotspot).unwrap_or_default()
            });
            let loc: Point<i32, Physical> = (rel - hotspot.to_f64()).to_physical_precise_round(scale);
            // smithay 0.7's cursor-plane copy assumes the whole client buffer
            // matches the visible surface. A viewport can make that untrue.
            out.push(SceneItem::Surface { surface: surface.clone(), loc, alpha: 1.0, kind: Kind::Unspecified });
        }
    }
}

/// A drag-and-drop icon: at the pointer, moved by its offsets, above
/// everything but the cursor (and in screenshots, as a window would be).
fn drag_icon_items(az: &Aizome, output: &Output, scale: f64, out: &mut Scene) {
    let Some(icon) = az.dnd_icon.clone() else { return };
    let geo = az.output_geometry(output);
    let at = az.pointer_pos + az.dnd_offset.to_f64();
    let bbox = smithay::desktop::utils::bbox_from_surface_tree(&icon, at.to_i32_round());
    if !bbox.overlaps(geo) {
        return;
    }
    let loc: Point<i32, Physical> = (at - geo.loc.to_f64()).to_physical_precise_round(scale);
    out.push(SceneItem::Surface { surface: icon, loc, alpha: 1.0, kind: Kind::Unspecified });
}
