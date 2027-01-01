# Rendering: GPU and software

Aizome draws in two places, and both have a GPU path and a software path.

| | GPU | Software |
|---|---|---|
| The compositor (window frames, tabs, composition, the overview, the switcher) | smithay's GLES renderer on the GPU | smithay's pixman renderer on the CPU |
| The shell and the apps | — | Sidestep's rasterizer (tiny-skia) on the CPU, into shared memory |

Clients always rasterize on the CPU: Sidestep draws only what changed, into
the shared-memory buffer the compositor shows, in parallel bands for large
changes. So an app looks and performs the same whichever renderer the
compositor uses, and the choice is the compositor's alone.

## Choosing

The compositor picks GLES and falls back to pixman by itself when there is
no usable GPU: no EGL display on the render node, no GBM, or a KMS device
without acceleration (a virtual machine's virtio-gpu without virgl, a
server's BMC framebuffer, a broken driver). It says which in its log ("udev
backend, pixman renderer") and in `aizomectl stats`.

To force one:

- Settings › Performance › Renderer: Automatic, GPU or Software (the
  `[performance] renderer` key: `auto`, `gpu`, `software`). It applies at the
  next login; Settings and `aizomectl stats` say so.
- `AIZOME_RENDERER=gles|pixman`, or `aizome --renderer gles|pixman`, for one
  run.

## What each mode does

Under GLES, client buffers are uploaded to textures when they are committed
and released straight away (so Sidestep draws the next frame into the same
buffer), damage tracking repaints only what changed, and window moves are
pure composition. Under pixman, the compositor composites client memory
directly, damage-tracked the same way; a buffer is released when the next one
replaces it.

Both scan out through KMS on real displays (udev backend, with libseat), and
both render offscreen for the headless backend that tests and screenshots
use.

## HDR color pipeline (GLES)

On HDR-capable outputs under GLES (when `GL_RGBA16F` offscreen render targets
are supported), Aizome runs a two-pass scene-referred pipeline:

1. **Pass 1 — Linear BT.2020 composition (`GL_RGBA16F`)**: every surface (and
   subsurface individually, so an HDR video subsurface inside an SDR browser
   window converts independently) is linearized by its transfer function
   (`compound_power_2_4` / sRGB, `ext_srgb`, `gamma22`, `gamma28`, `bt1886`,
   `ext_linear`, `st2084_pq`, `hlg`, or arbitrary power), converted from its
   primaries to BT.2020 with Bradford chromatic adaptation (or bypassed for
   `absolute_no_adaptation`), scaled to physical luminance in cd/m² (with SDR
   white mapped to the output's `sdr_brightness`, default 203 cd/m²), and
   optionally compressed with ITU-R BT.2390 hue-preserving Hermite-spline tone
   mapping when source peak exceeds output peak. Solid compositor elements
   (tabs, frames, shadows) convert on the CPU to linear BT.2020 cd/m². In the
   Full effects tier, dual-Kawase backdrop blur (`blur.rs`) allocates
   `GL_RGBA16F` intermediates so highlights above SDR white are not clipped
   behind frosted shell surfaces.
2. **Pass 2 — Display encoding (10-bit PQ)**: the persistent FP16 intermediate
   is presented into the output's 10-bit `XRGB2101010` / `ARGB2101010` /
   `ABGR2101010` framebuffer (with a 5-frame damage ring buffer preserving
   partial damage on triple-buffered swapchains). Pass 2 applies Night Light as
   a linear BT.2020 matrix (keeping the CRTC's legacy gamma LUT at identity),
   clamps to the output gamut and luminance ceiling, encodes ST.2084 PQ, and
   adds 10-bit triangular-PDF interleaved gradient noise dithering to prevent
   banding in dark gradients.

On SDR outputs, unmanaged sRGB surfaces take the existing single-pass fast path
with zero shader override overhead; color-managed wide-gamut or HDR surfaces
on SDR outputs are individually transformed and BT.2390 tone-mapped into sRGB
(and excluded from SDR direct scanout). Screenshots, screencopy,
image-copy-capture, and mirrors render with BT.2390 SDR tone mapping.

Under pixman, HDR is unavailable (`hdr_supported: false`); HDR requests are
rejected cleanly and clients continue rendering in SDR.

## Measured

Release builds, 2880×1800 at scale 2 on this laptop (Intel), CPU time per
frame the compositor renders (see `performance.md` for method and the full
tables):

| | GLES p50 / p95 | pixman p50 / p95 |
|---|---|---|
| Moving a window | 0.34 / 0.67 ms | 0.54 / 0.84 ms |
| A client drawing every frame | 0.39 / 0.60 ms | 1.59 / 1.97 ms |
| A full-screen client | 0.38 / 0.58 ms | 2.53 / 3.55 ms |
| The Desks overview opening and closing (19 October) | 0.60–1.05 / 1.2–4.1 ms | 1.6–2.3 / 2.9–6.8 ms |
| A frosted menu (Full) over a moving window (19 October) | 0.55–0.95 / 0.86–3.3 ms | 0.73–0.82 / 1.4–3.6 ms (no blur) |

The 19 October rows are from `examples/frame_bench` (`--only overview`,
`--only frost`) on a machine other builds shared (load 3 to 19): their
high p95s are other processes as much as the frames (a frame the bench
measures is wall time).

In the NixOS VM test (virtio-gpu, no 3D, so pixman on KMS at 1440×900), a
whole session — login, terminal, Settings, Calculator, Files, lock and unlock
— rendered at p50 0.4–0.6 ms and p95 1.4–3.8 ms.

## Differences and limits in software mode

- **The Desks overview** used to scale every window's thumbnail on the CPU
  each frame and blend the whole output several times a frame while it
  faded in (p95 about 20 ms at 2880×1800). Now each thumbnail is kept as a
  picture at its size, scaled again only where its window drew
  (`thumbs.rs`), and the overview's see-through pieces lying on a flat
  colour are filled as the colour they make rather than blended
  (`Painter::ground`, pixman only: under GLES the opaque pieces would only
  give the damage tracker more to cut around). A frame fading in costs
  about a millisecond; what's left over 2 ms are its opening and closing
  frames, which repaint the whole output as a full-screen client does.
  The same pictures make pixman draw the filter's dimmed thumbnails as GLES
  does (it drew them far too pale).
- **Night Light** uses the display's gamma table (CRTC GAMMA_LUT) on SDR
  outputs, which works in both modes on real hardware; on HDR outputs under
  GLES, the CRTC gamma table is reset to identity and Night Light runs as a
  linear BT.2020 matrix in the PQ encoding pass. An SDR display without a
  gamma table (most virtual GPUs, headless outputs) can't show it, and
  Settings hides the switch there.
- **Mirroring** reads the source output back on the CPU in both modes.
- **Effects** cost little in either mode: Aizome's look is hard shadows,
  opaque surfaces and motion that moves layers. The Full effects tier (not
  the default) makes the shell's menus, the Deskbar, the palette and the
  notification cards translucent with a fine grain (frost), which the
  compositor blends. **Under GLES it also blurs what's behind them**
  (`blur.rs`, chosen by the logic's `frost.rs`): the frame copies what it
  holds under such a surface so far, blurs it with dual Kawase (the copy at
  half size, down to an eighth and back up, sampling 32 pixels beyond the
  surface) and draws the blur only where the surface's own pixels are at
  least 75% opaque, so the face shows a soft backdrop and the hard shadow
  and clear gaps stay as drawn. It's taken again only when something under
  it changed (an element came, went, moved or drew there); otherwise the
  frame draws the blur it kept. Under pixman the frost is as the shell draws
  it, with nothing blurred; outputs that are rotated or flipped don't blur
  either.

Nothing was given up for software rendering: every feature of the desktop
works under pixman, and the VM test runs the whole session that way.
