//! GLES contexts owned by the compositor (udev and headless).

use std::ffi::CStr;

use smithay::backend::egl::context::ContextPriority;
use smithay::backend::egl::ffi::egl;
use smithay::backend::egl::{EGLContext, EGLDisplay, wrap_egl_call_ptr};
use smithay::backend::renderer::gles::{Capability, GlesRenderer};
use smithay::backend::renderer::multigpu::gbm;

pub(super) fn nvidia(display: &EGLDisplay) -> bool {
    // Safety: the display is initialized and owns the returned vendor string.
    let vendor = wrap_egl_call_ptr(|| unsafe { egl::QueryString(**display.get_display_handle(), egl::VENDOR as i32) });
    vendor.is_ok_and(|s| unsafe { CStr::from_ptr(s) }.to_bytes() == b"NVIDIA")
}

/// Only for fresh contexts that we never share. Each GPU has its own GL
/// objects. Cross-GPU copies use DMA-BUFs and completion fences.
/// Sharing a context later would break this contract.
pub(super) fn renderer(display: &EGLDisplay, priority: Option<ContextPriority>) -> Result<GlesRenderer, gbm::Error> {
    let context = match priority {
        Some(p) => EGLContext::new_with_priority(display, p)?,
        None => EGLContext::new(display)?,
    };
    // Safety: we just made this context and only the main thread will use it.
    let mut caps = unsafe { GlesRenderer::supported_capabilities(&context)? };
    configure(&mut caps, nvidia(display), context.is_shared());
    // Safety: the same context is still current only on this thread.
    Ok(unsafe { GlesRenderer::with_capabilities(context, caps)? })
}

fn configure(caps: &mut Vec<Capability>, nvidia: bool, shared: bool) {
    // In one context GL orders uploads and draws already. Avoid the GL
    // sync object per texture read/write that grows NVIDIA's bookkeeping.
    // Keep ExportFence for frame completion, capture and cross-GPU copies.
    if nvidia && !shared {
        caps.retain(|c| *c != Capability::Fencing);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Capability::{Blit, ExportFence, Fencing};

    #[test]
    fn only_private_nvidia_contexts_omit_texture_fences() {
        for (nvidia, shared) in [(true, false), (true, true), (false, false), (false, true)] {
            let mut caps = vec![Fencing, Blit, ExportFence];
            configure(&mut caps, nvidia, shared);
            if nvidia && !shared {
                assert_eq!(caps, [Blit, ExportFence]);
            } else {
                assert_eq!(caps, [Fencing, Blit, ExportFence]);
            }
        }
    }
}
