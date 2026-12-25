# Smithay

> **Prototype status (`proto/smithay-xwayland`):** The baseline policy below
> describes `main` (Smithay 0.7.0 from crates.io, no fork). On the
> `proto/smithay-xwayland` branch, Aizome prototypes replacing
> `xwayland-satellite` with an in-tree hardened Smithay fork based on
> `master@57e6972` (`desktop/aizome/smithay/`, patch list in
> [`SEKKA_PATCHES.md`](../../../desktop/aizome/smithay/SEKKA_PATCHES.md)).
> Merging this approach requires a project-lead decision on the fork policy
> and `0.7.0 → master` migration options documented in
> [Fork and upgrade options](#fork-and-upgrade-options) below.

Aizome's compositor (`desktop/aizome/crates/aizome-comp-core`) is built on
Smithay 0.7.0 from crates.io (`desktop/aizome/Cargo.toml`). Sekka carries no
patched copy of Smithay: there's no `[patch]`, vendored source or Nix patch for
it. Where Smithay has a bug, Aizome works around it in its own code. This page
lists those bugs, where each stands upstream, and what Aizome can drop once
Smithay has the fix in a release that Aizome uses. Smithay hasn't released
since 0.7.0, so "fixed upstream" here means fixed on `master` only.

## Fork and upgrade options

Replacing `xwayland-satellite` with native Smithay `XWayland`/`X11Wm` requires
changes inside Smithay itself (lazy socket activation, nested `XdndAware` +
`XdndProxy` resolution, bidirectional INCR backpressure, incoming INCR fix,
`X11Wm::unregister`, `Xft.dpi`, and `XwmId`-safe teardown). Because Smithay
has not cut a release since 0.7.0 and has not reviewed Sekka's upstream PRs
(`Smithay#2265`–`#2267`, citing its AI policy), there are four options:

| Option | Pros | Cons / Risks |
| --- | --- | --- |
| **A. In-tree vendored fork on `master@57e6972`** *(current `proto/smithay-xwayland`)* | Single-repo atomic commits; can share `aizome-typestate` directly; unlocks upstream `master` fixes (`Smithay#1963`, `#2045`, `#2213`, `image_copy_capture`) and lets Aizome carry `Smithay#2265`/`#2266`/`#2267` directly; easy to evolve into an Aizome-specific compositor library. | Reverses Sekka's no-fork policy; pulls ~500 upstream commits across DRM, renderer, and backends (requires physical-hardware + multi-GPU + NVIDIA validation before `main`); compiling `smithay` as first-party in `workspace.nix` adds it to every `aizome` Nix package build (moving it to `aizome-dependencies` avoids that when idle, at the cost of rebuilding all deps whenever `smithay/src` changes); fork unit tests are outside `desktop/aizome/Cargo.lock`. |
| **B. External git fork (`bitemyapp/smithay`) pinned by rev** | Keeps Sekka's git tree clean; compiles once in `aizome-dependencies` so incremental `aizome` builds stay fast (~64 units); separates upstreamable Smithay commits from Sekka commits. | Two-repo lockstep workflow for every compositor fix; cannot depend on in-tree `aizome-typestate` without duplicating or publishing it; still carries the same `0.7.0 → master` hardware validation risk and long-term rebase burden. |
| **C. Fork pinned to `0.7.0` with backported XWayland patches** | Isolates DRM/renderer/backend blast radius on physical hardware (only XWayland/DnD/selection changes). | Substantial manual backport of ~500 upstream commits' worth of `DndFocus`/`Source`, `xwayland-shell-v1`, and `wayland-server` refactoring; still requires maintaining a fork and still cannot drop the `master`-only workarounds below. |
| **D. Keep `xwayland-satellite` on `0.7.0` (status quo)** | Zero Smithay fork maintenance; zero DRM/backend regression risk. | Keeps external bridge process + extra surface/buffer hop; X11 windows report satellite's PID instead of real XRes PIDs; bidirectional & nested-child XDND (DAW/VST3, PR #352) remains broken unless Sekka forks/patches `xwayland-satellite` instead. |

### Pre-merge requirements if Option A or B is chosen

1. **Hardware validation of the `0.7.0 → master` jump:** Run physical-hardware
   checks on DRM/KMS, multi-GPU (`#277`/`#281`), NVIDIA GL fence behavior
   (`#317`), and hardware cursor planes (`#276`/`#326`). Headless and QEMU VM
   tests do not cover these paths.
2. **Workarounds that become droppable on `master`:** `protocols/toplevel_icon.rs`
   (`Smithay#1963`), `protocols/toplevel_tag.rs` (`Smithay#2045`), the IME
   keymap limitation in `docs/compositor.md` (`Smithay#2213`), and potentially
   `protocols/image_copy_capture.rs`. The in-tree fork already carries
   `Smithay#2215` (stale IME commits) and `Smithay#2267` (`wl_data_source.target`,
   now verified in `tests/protocols.rs`), while keeping `toplevel_icon.rs` and
   `toplevel_tag.rs` untouched on the prototype branch to minimize rebase
   friction against `main`. (`Smithay#2265` and `#2266` remain unapplied
   pending hardware cursor validation.)
3. **Nix build & test wiring decision:** Decide whether `smithay` stays
   first-party in `workspace.nix` (fast Smithay edits, slower Aizome-only Nix
   builds) or moves into an Aizome-specific dependency derivation once patches
   settle, and whether to add a dedicated Nix check derivation for
   `aizome-comp --test xwayland`.

---

Checked on 2026-11-10 against Smithay's `master` at d09642cc (committed
2026-11-09), 515 commits after 0.7.0. The patches here were made on 65aa86fa
(2026-11-03), two commits before it.

| Bug | Aizome's workaround, to drop once fixed | Upstream, 2026-11-10 |
| --- | --- | --- |
| [The hardware cursor copy runs past the cursor plane](#hardware-cursor-copy) | Client cursor surfaces kept off the cursor plane ([`render.rs`](../../../desktop/aizome/crates/aizome-comp-core/src/render.rs), since #326) | Open, not reviewed: [Smithay#2265](https://github.com/Smithay/smithay/pull/2265), sent from Sekka. A maintainer cited the AI policy on its description ([status](#sent-from-sekka)) |
| [`set_modifier_state` resets the layout](#set_modifier_state-resets-the-layout) | None: the layout is set after a new keymap either way. A comment on the order of the two calls goes ([`keyboards.rs`](../../../desktop/aizome/crates/aizome-comp-core/src/keyboards.rs)) | Open, not reviewed: [Smithay#2266](https://github.com/Smithay/smithay/pull/2266), sent from Sekka. A maintainer cited the AI policy on its description and the unticked DCO box ([status](#sent-from-sekka)) |
| [Drag sources never hear `target`](#drag-sources-never-hear-target) | None. The drag test can check `target` ([`tests/protocols.rs`](../../../desktop/aizome/crates/aizome-comp/tests/protocols.rs)) | Open, not reviewed: [Smithay#2267](https://github.com/Smithay/smithay/pull/2267), sent from Sekka. A maintainer cited the AI policy on its description and the unticked DCO box ([status](#sent-from-sekka)) |
| [Stale input method commits are discarded](#stale-input-method-commits) | Aizome handles `zwp_input_method_v2.commit` itself ([`handlers.rs`](../../../desktop/aizome/crates/aizome-comp-core/src/handlers.rs)) | Open since 2026-10-13, not reviewed: [Smithay#2215](https://github.com/Smithay/smithay/pull/2215), from another compositor's author |
| [xdg-toplevel-icon disconnects Chromium and Electron](#xdg-toplevel-icon) | Aizome's own xdg-toplevel-icon ([`protocols/toplevel_icon.rs`](../../../desktop/aizome/crates/aizome-comp-core/src/protocols/toplevel_icon.rs)) | Fixed on `master`: [Smithay#1963](https://github.com/Smithay/smithay/pull/1963) |
| [A toplevel's description replaces its tag](#xdg-toplevel-tag) | Aizome keeps the tag from the handler ([`protocols/toplevel_tag.rs`](../../../desktop/aizome/crates/aizome-comp-core/src/protocols/toplevel_tag.rs)) | Fixed on `master`: [Smithay#2045](https://github.com/Smithay/smithay/pull/2045) |
| [An input method's keyboard grab keeps its first keymap](#input-method-keymaps) | A documented limitation ([`docs/compositor.md`](../../../desktop/aizome/docs/compositor.md)) | Fixed on `master`: [Smithay#2213](https://github.com/Smithay/smithay/pull/2213) |
| [Releasing an input method's grab ends a menu's](#input-method-grab-release) | Menus never replace the input method's grab ([`focus.rs`](../../../desktop/aizome/crates/aizome-comp-core/src/focus.rs), from bitemyapp/aizome#77 and bitemyapp/aizome#79) | Reported by a cosmic-comp user, with no reply: [Smithay#2263](https://github.com/Smithay/smithay/issues/2263) |
| [GPU synchronization](#gpu-synchronization) | #281 and #317, both open | Not sent; [Smithay#2264](https://github.com/Smithay/smithay/pull/2264) was closed |

## Sent from Sekka

Each `.patch` here is `git format-patch` output for the commit its pull
request carries, on Smithay's `master` at 65aa86fa, so `git am` applies it
there. All three still apply at d09642cc. The branches are on
[bitemyapp/smithay](https://github.com/bitemyapp/smithay).

On 2026-11-10 the three pull requests are open and not reviewed, and no CI has
run on any of them. Every commit says it was developed with AI assistance,
which Smithay's [AI policy](https://github.com/Smithay/smithay/blob/master/AI.md)
requires of commits, and each description names the AI tool its change was
prepared with. The policy also asks contributors not to write pull request
descriptions with generative AI. On 2026-11-06, a few hours after the pull
requests were opened, a Smithay maintainer commented on each of the three,
quoting that part of the policy. On Smithay#2266 and Smithay#2267 the comment
adds that the Developer Certificate of Origin checkbox is mandatory: it is
unticked in both descriptions, and ticked in Smithay#2265's. None of the three
comments has had a reply.

### Hardware cursor copy

[cursor-copy-bounds.patch](cursor-copy-bounds.patch), 408ab74e, branch
`codex/cursor-copy-bounds`, sent on 2026-11-06 as
[Smithay#2265](https://github.com/Smithay/smithay/pull/2265).

`DrmCompositor` copies a cursor element straight into the cursor plane's buffer
when it can (`copy_element_to_cursor_bo`). It checked that the element fits the
plane, then copied the element's whole buffer at the plane's stride. An element
can show part of a larger buffer, and where that buffer is also larger than the
plane, the copy overruns the mapping and panics the compositor. Aizome hit this
in #276: a 72 px Adwaita image drawn as a 64 px pointer on a 64×64 cursor plane
crashed every login. The fix requires the whole source buffer to match the
element and fit the plane, and bounds the copy.

The patch has two unit tests. One checks which sources may be copied: not a
72 px buffer shown as 64 px, a stride wider than the plane's, or a buffer
shorter than its size says. The other checks the bounds of the row copy. On
65aa86fa with the patch both pass, and `cargo clippy` with `-D warnings` and
`cargo fmt --check` are clean, with the Smithay features Aizome enables (run
again on 2026-11-10). The fix has never run on a hardware cursor plane, and the
crash was not reproduced on one here: the cause of #276 was read from Smithay's
source, and virtual GPUs give Smithay no cursor plane
([Not Smithay bugs](#not-smithay-bugs)).

#326 (merged on 2026-11-06, cb414e91) makes every pointer image Aizome draws
exactly the size it is shown, which is right regardless. It also puts client
cursor surfaces on the primary plane (`cursor_items` in
[`desktop/aizome/crates/aizome-comp-core/src/render.rs`](../../../desktop/aizome/crates/aizome-comp-core/src/render.rs)),
because a client's `wp_viewport` can show part of a larger buffer. That second
part can go once Aizome has the fix. #276's reporter confirmed on 2026-11-07
that the session no longer crashes.

### `set_modifier_state` resets the layout

[set-modifier-state-layout.patch](set-modifier-state-layout.patch), d3f7407f,
branch `fix/set-modifier-state-layout`, sent on 2026-11-06 as
[Smithay#2266](https://github.com/Smithay/smithay/pull/2266).

`KeyboardHandle::set_modifier_state` passed the effective layout index masked
with `xkb::STATE_LAYOUT_DEPRESSED`, `_LATCHED` and `_LOCKED` to
`update_mask`. Those constants are state component flags (16, 32 and 64), not
masks for a layout index, so all three were 0 and the keyboard went back to its
first layout. The fix passes the current layout through. A new unit test sets
the second layout of a `us,de` keymap, sets Caps Lock, and checks the layout.

Aizome's per-keyboard keymaps (`apply_keymap` in
[`desktop/aizome/crates/aizome-comp-core/src/keyboards.rs`](../../../desktop/aizome/crates/aizome-comp-core/src/keyboards.rs))
carry Caps Lock and Num Lock over with `set_modifier_state`, then set the
layout again. The second step is still needed after a new keymap, so nothing is
dropped; the comment about the order can go.

### Drag sources never hear `target`

[data-source-target.patch](data-source-target.patch), c4d02874, branch
`fix/data-source-target`, sent on 2026-11-06 as
[Smithay#2267](https://github.com/Smithay/smithay/pull/2267).

A drag target's `wl_data_offer.accept` never reached the source client as
`wl_data_source.target`, which clients use to show whether a drop would be
accepted. Smithay's `master` added `Source::accepted` for proxying sources
(Smithay#2146) but `WlDataSource` kept the empty default. The fix sends
`target`, as Weston and wlroots do.

Aizome works around nothing here. `drag_and_drop_with_an_icon_and_actions` in
[`desktop/aizome/crates/aizome-comp/tests/protocols.rs`](../../../desktop/aizome/crates/aizome-comp/tests/protocols.rs)
notes that the source never hears `target`. With that test also waiting for
`target`, it fails on Smithay 0.7.0 (no `target` after 10 s) and passes with
the same one-line change in 0.7.0's `Accept` arm. Once Aizome has the fix, the
test can check `target`.

## Elsewhere upstream

### Stale input method commits

Smithay answers a `zwp_input_method_v2.commit` whose serial isn't the number of
`done` events sent with the text input's `done(0)`, to discard it. Both
protocols say such a commit is applied as normal. IBus 1.5 counts its serial
from zero again whenever a global is announced, so after a display was plugged
in, foot (which drops a `done` whose serial isn't its own) lost everything typed
through IBus. Aizome dispatches `commit` itself and always sends the text
input's own serial. [Smithay#2215](https://github.com/Smithay/smithay/pull/2215),
open since 2026-10-13 and not reviewed, makes the same change; once Aizome has
it, the `Dispatch<ZwpInputMethodV2>` override in
[`desktop/aizome/crates/aizome-comp-core/src/handlers.rs`](../../../desktop/aizome/crates/aizome-comp-core/src/handlers.rs)
can go back to Smithay's delegate.

### xdg-toplevel-icon

`ShmBufferUserData::remove_destruction_hook` in 0.7.0 removed the first hook
whose ID didn't match. An icon's hook stayed, so a buffer destroyed after its
icon, as Chromium and Electron do, raised `no_buffer` on the dead icon and the
client was disconnected. Aizome implements xdg-toplevel-icon-v1 itself.
[Smithay#1963](https://github.com/Smithay/smithay/pull/1963) fixed the
comparison on `master`; with it,
[`desktop/aizome/crates/aizome-comp-core/src/protocols/toplevel_icon.rs`](../../../desktop/aizome/crates/aizome-comp-core/src/protocols/toplevel_icon.rs)
can give way to Smithay's `XdgToplevelIconManager`, keeping
[`desktop/aizome/crates/aizome-comp/tests/chromium.rs`](../../../desktop/aizome/crates/aizome-comp/tests/chromium.rs).

### xdg-toplevel-tag

In 0.7.0 `set_toplevel_description` stores the description where the tag is
kept (`XdgToplevelTagSurfaceData`), so a window that sets both reads back its
description as its tag. Aizome reads the tag to tell its apps' utility
windows, and keeps its own copy from `XdgToplevelTagHandler::set_tag`, which
is given the right string.
[Smithay#2045](https://github.com/Smithay/smithay/pull/2045) stores the
description in its own field (checked on 2026-11-22 against `master` at
a38bb709); with it,
[`desktop/aizome/crates/aizome-comp-core/src/protocols/toplevel_tag.rs`](../../../desktop/aizome/crates/aizome-comp-core/src/protocols/toplevel_tag.rs)
can read Smithay's record and drop its own.

### Input method keymaps

In 0.7.0 an input method's keyboard grab got the keymap only when it began, so
while IBus or Fcitx 5 held the grab, a keyboard's own keymap never reached it
([`desktop/aizome/docs/compositor.md`](../../../desktop/aizome/docs/compositor.md),
"Keyboards of their own"). [Smithay#2213](https://github.com/Smithay/smithay/pull/2213)
sends keymap changes to the grab, so the limitation lifts once Aizome has it.

### Input method grab release

The keyboard has one grab. When an input method destroys its keyboard grab,
Smithay calls `unset_grab()` without checking whose grab is active, so a menu's
grab that replaced the input method's ends too. Aizome's menus no longer replace
the input method's grab: they take the keyboard's focus and set their own grab
once the input method lets go
([`desktop/aizome/crates/aizome-comp-core/src/focus.rs`](../../../desktop/aizome/crates/aizome-comp-core/src/focus.rs),
from bitemyapp/aizome#77 and bitemyapp/aizome#79).
[Smithay#2263](https://github.com/Smithay/smithay/issues/2263) reports this. A
cosmic-comp user opened it on 2026-11-04, not Sekka, and it has no reply.
Smithay's maintainers want nested grabs rather than a narrow fix (said on
[Smithay#2147](https://github.com/Smithay/smithay/pull/2147), which is open),
so Sekka sent nothing.

### GPU synchronization

Two problems are on Smithay's `master` as in 0.7.0:

- The GLES renderer puts a GL fence after every texture upload and every draw
  that reads a texture. NVIDIA 615.78 leaks every sync object (#317).
- `MultiRenderer` reuses one dmabuf per pair of GPUs for cross-GPU copies and
  doesn't wait for the last copy before drawing into it again, so a second
  output on the other GPU can show the first's pixels (#277, #281).

[Smithay#2264](https://github.com/Smithay/smithay/pull/2264), which fenced
textures only for shared contexts, was closed in favour of one change for both.
That change is on `upstream/texture-and-multigpu-sync` in
[bitemyapp/smithay](https://github.com/bitemyapp/smithay), written for 0.7.0. It
needs porting to `master` before it can be sent. Until then, #281 and #317 are
Aizome's workarounds.

## Not Smithay bugs

These looked like Smithay bugs and aren't, or aren't fixes Sekka has:

- Idle inhibitors: Smithay calls `IdleInhibitHandler::uninhibit` only when the
  client destroys the inhibitor, as its documentation says, so Aizome drops an
  inhibitor with its surface
  ([`desktop/aizome/crates/aizome-comp-core/src/idle.rs`](../../../desktop/aizome/crates/aizome-comp-core/src/idle.rs)).
- Cursor planes in VMs: virtio-gpu, qxl and vmwgfx show cursor planes only to
  clients that set `DRM_CLIENT_CAP_CURSOR_PLANE_HOTSPOT`, which Smithay doesn't
  support ([Smithay#2012](https://github.com/Smithay/smithay/issues/2012)). That
  kept #276's crash out of a VM test.
- ext-image-copy-capture: 0.7.0 has none, so Aizome implements it
  ([`desktop/aizome/crates/aizome-comp-core/src/protocols/image_copy_capture.rs`](../../../desktop/aizome/crates/aizome-comp-core/src/protocols/image_copy_capture.rs);
  `capture.rs` beside it holds what it shares with wlr-screencopy). Smithay's
  `master` has `wayland::image_copy_capture`.
- fifo and commit-timing barriers wait for the compositor to release them
  ([`desktop/aizome/crates/aizome-comp-core/src/pacing.rs`](../../../desktop/aizome/crates/aizome-comp-core/src/pacing.rs)),
  by design.
