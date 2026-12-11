# Patched components

Aizome's NixOS module (`nix/module.nix`) builds some of the programs the
session runs from Nixpkgs with patches. Each section here covers one of
them: what the patches fix, where they come from, their limits, how to
check them, and when to drop them. The patch files are in `nix/`, next to
the module.

## xwayland-satellite: drag and drop with X11 apps

Aizome runs X11 apps through `xwayland-satellite`. In 0.8.3, as Nixpkgs
ships it, satellite breaks drag and drop with X11 apps in two ways:

- **Wayland → X11:** satellite has no drag-and-drop bridge in that
  direction (upstream issue
  [#133](https://github.com/Supreeeme/xwayland-satellite/issues/133)).
  Nothing dragged from Hako, a browser or another Wayland app reaches an
  X11 window.
- **X11 → X11:** satellite puts every X11 window at the X screen's origin,
  because Wayland doesn't tell clients where their windows are (upstream
  issue [#100](https://github.com/Supreeeme/xwayland-satellite/issues/100)).
  An X11 app looks for its drop target at the pointer's position on the X
  screen. While a button is held, the window the drag started from keeps
  the pointer and stays on top of the X stack, so the app finds itself, or
  whatever window happens to be at that point.

Audio workstations show this most, since a plug-in's editor is an X11
window of its own. Dragging a sample from Bitwig Studio's browser onto
Serum 2 stays inside Bitwig with the unpatched satellite.

The module applies two patches, in this order:

1. `xwayland-satellite-wayland-to-x11-dnd.patch` is upstream's open pull
   request [534](https://github.com/Supreeeme/xwayland-satellite/pull/534),
   unchanged (commit `390df89`). Satellite becomes the XDND source for a
   Wayland drag over one of its windows, and serves `XdndSelection` from
   the Wayland offer.
2. `xwayland-satellite-x11-drags.patch` is Sekka's and hasn't been sent
   upstream.
   - When an X11 client takes `XdndSelection` while a button is held on one
     of satellite's windows, satellite starts a Wayland drag from that
     window. The compositor then reports the surface under the pointer.
   - **Over an X11 window:** satellite raises it and moves Xwayland's
     pointer to the matching point on the X screen. The X11 client then
     finds that window and runs XDND with it as it would on an X server.
     Xwayland's pointer stays on the drag's own window, offset from it,
     because entering another surface would make Xwayland release the held
     button.
   - **Over a Wayland window:** an `XdndAware` proxy above every X11 window
     is the client's target, and the Wayland client reads the data through
     `XdndSelection` conversions. Only copy is offered, and `DELETE` and
     `TIMESTAMP` aren't offered as types, so a Wayland target can't make
     the X11 client delete what it dragged.
   - **Drag icons:** windows of type `_NET_WM_WINDOW_TYPE_DND` get an empty
     input region, so the icon under the pointer is never the drop target.

Both patches follow XDND, ICCCM and EWMH only. Nothing in them names an
app.

### Limits

- **The target still decides whether to take a drop.** A plug-in window
  gets one only if the plug-in, or its host, accepts XDND there.
  - Bitwig Studio 6.1.7 sends XDND from its browser to plug-in windows
    (6.1.5's release notes add dragging into plug-in windows). 6.1.4 sends
    none, even with these patches.
  - REAPER forwards drops from other apps to its plug-ins. Its Media
    Explorer's drags stay inside REAPER.
- **Serum 2 (Linux beta) accepts or refuses by exact position.** Inside an
  oscillator panel, its answer can change within a few pixels. The
  pattern is the same on an X server with a window manager. A source like
  Bitwig drops only if the last answer was accept and cancels otherwise, so
  a drop can need a small nudge before releasing.
- **The X11 app's own drag cursor isn't shown** while satellite carries its
  drag, because the compositor holds the pointer.
- **GTK apps as Wayland targets** ask for the document portal's types
  first, so they need the session's document portal.

### Checking it

```sh
nix build .#aizome-checks.xwayland-dnd -L
```

The VM check drags a file with the real pointer:

- X11 → X11, with GTK 3's dragon-drop as the source and the target.
- Wayland → X11.
- X11 → Hako.

Each target is placed apart from its source and away from the X screen's
origin. With Nixpkgs' unpatched satellite, the check fails at the first
drag.

Manual runs used a headless Aizome on a workstation, with Serum 2's native
Linux VST3 beta:

- **8 November 2026:**
  - A file dragged from a Wayland source reached Serum's oscillators in
    REAPER 7.84 and Bitwig Studio 6.1.4.
  - An X11 drag reached Serum in REAPER.
  - Bitwig 6.1.4's browser sent no XDND to Serum.
- **1 December 2026:** a sample dragged from Bitwig Studio 6.1.7's browser
  loaded into Serum's OSC A.
  - With the unpatched satellite, Bitwig took `XdndSelection` but sent no
    XDND message, and the drop stayed in Bitwig.
  - On a rootful Xwayland with openbox and no satellite, Bitwig sent the
    same messages to Serum, and Serum accepted and refused at the same
    positions.

These are component, VM and headless checks. They don't qualify an ISO or
physical hardware.

### When to drop them

- Drop the first patch once a satellite release that includes pull request
  534 reaches Nixpkgs.
- Rework or drop the second if upstream fixes issue #100 some other way.
  Satellite's [AI policy](https://github.com/Supreeeme/xwayland-satellite/issues/512)
  allows AI-assisted code that the submitter understands. Issues, PR
  descriptions and replies to review must be written by a person, and
  oversized AI-generated PRs won't be reviewed. Sending this patch upstream
  therefore needs a person to own it, as a small PR after 534 is resolved.
