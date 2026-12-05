# Sekka Smithay Fork — Patch Inventory & Maintenance Notes

- **Upstream base:** `https://github.com/Smithay/smithay` `master` @ `57e6972` (post-0.7.0; `Cargo.toml` package version remains `0.7.0` pending upstream release).
- **Workspace integration:** Excluded from `desktop/aizome/Cargo.toml` (`exclude = ["smithay"]`) and referenced by path via `smithay = { path = "smithay", ... }`. Covered by `aizome-comp-core/build.rs` ABI fingerprinting and `desktop/aizome/nix/default.nix` narrow fileset.

## Patches Carried Over Upstream `57e6972`

### 1. XWayland Server & Lazy Socket Activation (`src/xwayland/xserver.rs`, `x11_sockets.rs`)
- Added `XWaylandSockets::prepare(display, abstract_socket)` + `XWayland::spawn_with_sockets(...)` so Aizome can pre-bind `/tmp/.X11-unix/X<N>` (and the abstract socket) at compositor start, export `DISPLAY=:<N>` immediately, and spawn `Xwayland` lazily on the first X11 client connection.
- Added `XWaylandClientData::terminate_and_wait()` for deterministic teardown/reaping, plus a synchronous `try_wait()` fast-path in `XWaylandClientData::disconnected()` so already-dead Xwayland processes drop `/tmp/.X{n}-lock` immediately.
- Reified `XWayland` startup lifecycle via `Startup` (`aizome-typestate`).
- Preserved listen backlog `listen(fd, 128)` for concurrent first-connection bursts.

### 2. X11 Window Manager Lifecycle & HiDPI (`src/xwayland/xwm/mod.rs`, `settings.rs`)
- Added `X11Wm::unregister(handle)` to cleanly remove calloop sources (X11 event source, focus-release ping, offer-expiry timer, active selection/DnD transfers) before drop.
- Added defaulted `XwmHandler::try_xwm_state(xwm_id)` so teardown and stale-`XwmId` surfaces cannot panic `xwm_state` or message reused XIDs after a restart.
- Added `X11Wm::is_xdnd_active()` and `X11Wm::has_active_offer()`.
- Added `X11Wm::connected_client_pids()` via `XResQueryClients` + `XResQueryClientIds` for lightweight startup/diagnostic X11 client attribution (including windowless clients).
- Added `X11Wm::set_xft_dpi(dpi)` (`RESOURCE_MANAGER` non-destructive update) and batched `XSettings::set_batch` updates.
- Flushed `set_selection_owner` in `X11Wm::new_selection(Some(...))`.
- Fixed upstream `X11Wm::set_randr_primary_output` deafness bug: previously pushed `randr_set_output_primary`'s sequence number into `sequences_to_ignore` without a trailing X11 request or `flush()`, leaving `X11Wm` silently ignoring every subsequent X11 event from other clients (all of which carry the connection's last-processed sequence number) whenever `set_randr_primary_output` was the final WM request. Now updates `self.randr_primary` directly (already deduplicated by `Event::RandrNotify`) and flushes; also flushes `ungrab_server` in `MapRequest`/`UnmapNotify` server-grab guards.
- Guarded `XdndEnter` `pointer.frame` poke to grabbed pointers only.
- Fixed swapped doc comments on `X11Wm::update_stacking_order_downwards` (top → bottom) and `X11Wm::update_stacking_order_upwards` (bottom → top).
- Ignored `BadWindow` quietly (via `reply_unchecked`) in `CreateNotify` and `MapRequest` for short-lived X11 windows destroyed before WM inspection.
- Deduplicated `TARGETS` atoms in `SelectionRequest` (preserving order so `TEXT` / `UTF8_STRING` are not advertised multiple times).

### 3. Bidirectional XDND & Nested `XdndAware` Support (`src/xwayland/xwm/dnd.rs`, `src/input/dnd/grab.rs`)
- Added `TargetEndpoint` branded type enforcing `XdndProxy` resolution and recursive `find_xdnd_endpoint` child traversal (up to 32 levels) so Wayland→X11 drops reach nested `XdndAware` child windows (e.g., VST3 plugin editors inside DAWs, Sekka PR #352).
- Reified Wayland→X11 offer lifecycle in `OfferPhase` (`aizome-typestate`):
  - Restricted `retarget` to hover states (`HoverIdle | HoverAwaitingStatus`).
  - Supported optimistic early drops released before the first `XdndStatus` (`received_status == false` → `DroppingAwaitingStatus` → `XdndDrop` on accept or `XdndLeave` + cancel on reject).
  - Added timer-based stale offer expiry (`OFFER_FINISH_TIMEOUT = 5 s` via `X11Wm::arm_offer_expiry`) so unresponsive X11 drop targets cannot hang Wayland drag sources or wedge subsequent X11 drags.
- Reified X11→Wayland drag lifecycle in `DragPhase` (`aizome-typestate`), fixing the `IsAlive` tautology and the drop-ordering race where Wayland calls `finished()` before `XdndDrop`.
- Allocated per-transfer `InputOnly` requestor windows in `request_x11_dnd_transfer` (fixing concurrent `receive()` clobbering and wrong requestor ID).
- Saved `pending_focus` in `DnDGrab` so Wayland `enter` fires immediately when `XdndEnter` populates MIME types without requiring another pointer motion event.
- Prioritized `text/uri-list` as `primary_mime` when offered.
- Kept the requested action (`preferred_action`) in Wayland→X11 `XdndPosition` after an `XdndStatus` reject (only informing the Wayland source `accepted(None)` / `choose_action(None)`), so GTK/Chromium/partial-drop-zone targets that reject one region accept when the pointer moves onto a valid drop region.

### 4. Selection / Clipboard & Bidirectional INCR Backpressure (`src/xwayland/xwm/selection.rs`, `src/xwayland/xwm/mod.rs`, `src/wayland/selection/`)
- Reified `SelectionOwner`, `SelectionNotifyKind`, `effective_request_property`, and `OutgoingPhase` (`aizome-typestate`), eliminating duplicate 0-byte INCR terminators and spurious `cleared_selection` emissions.
- Kept `send_fd` blocking (only `recv_fd` `O_NONBLOCK`) per Wayland `wl_data_source.send` contract so >64 KiB senders don't truncate on `EAGAIN`.
- Subscribed to `PROPERTY_CHANGE` on outgoing INCR requestors (preserving existing masks) so `InputOnly` requestors deliver `PropertyNotify(DELETE)`.
- Added outgoing INCR backpressure (`OutgoingStep::PauseReading` / `PostAction::Disable` once a 64 KiB chunk is buffered, resumed via `loop_handle.enable` on `PropertyNotify(DELETE)`), removing unbounded buffering and the 64 MiB abort cap.
- Fixed upstream incoming X11→Wayland INCR chunk truncation (`get_property(delete=false)` on `PropertyNotify(NEW_VALUE)` + flushed `delete_property` in `write_selection_callback` after draining to `fd`).
- Replaced O(n²) `Vec::split_off` with `VecDeque<u8>` in both `OutgoingTransfer` and `IncomingTransfer`, and redacted clipboard bytes in `IncomingTransfer`'s `Debug` impl.
- Added `current_data_device_selection_mime_types` and `current_primary_selection_mime_types` seat helpers for live lazy-start selection sync.

### 5. XSync & `xwayland-shell-v1` Hardening (`src/xwayland/xwm/surface.rs`, `src/wayland/xwayland_shell.rs`)
- Reified `_NET_WM_SYNC_REQUEST` tracking in `SyncTracker` (`aizome-typestate`) and guarded `_XWAYLAND_ALLOW_COMMITS` + `sync_timeout_alarm` rollback via `Unsettled` without double-destroying the alarm on error unwind.
- Reified `xwayland-shell-v1` serial/surface rendezvous in `SerialRendezvous`.

## Running Fork Unit & `compile_fail` Doctests

Because `smithay` is excluded from Aizome's Cargo workspace (so Smithay's dev-dependencies don't enter `desktop/aizome/Cargo.lock`), run its tests via `--manifest-path` inside `nix develop .#aizome` and clean the temporary lockfile/target afterward:

```bash
cd desktop/aizome
cargo test --manifest-path smithay/Cargo.toml --lib --features xwayland,wayland_frontend xwayland
RUSTC_BOOTSTRAP=1 cargo test --manifest-path smithay/Cargo.toml --doc --features xwayland,wayland_frontend xwayland::
rm -rf smithay/Cargo.lock smithay/target
```
