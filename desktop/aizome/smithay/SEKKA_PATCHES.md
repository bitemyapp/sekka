# Sekka Smithay Fork — Patch Inventory & Maintenance Notes

- **Upstream base:** `https://github.com/Smithay/smithay` `master` @ `57e6972` (post-0.7.0; `Cargo.toml` package version remains `0.7.0` pending upstream release).
- **Workspace integration:** Excluded from `desktop/aizome/Cargo.toml` (`exclude = ["smithay"]`) and referenced by path via `smithay = { path = "smithay", ... }`. Covered by `aizome-comp-core/build.rs` ABI fingerprinting and `desktop/aizome/nix/default.nix` narrow fileset.

## Patches Carried Over Upstream `57e6972`

### 1. XWayland Server & Lazy Socket Activation (`src/xwayland/xserver.rs`, `x11_sockets.rs`)
- Added `XWaylandSockets::prepare(display, abstract_socket)` + `XWayland::spawn_with_sockets(...)` so Aizome can pre-bind `/tmp/.X11-unix/X<N>` (and the abstract socket) at compositor start, export `DISPLAY=:<N>` immediately, and spawn `Xwayland` lazily on the first X11 client connection.
- Added `XWaylandClientData::terminate_and_wait()` for deterministic teardown/reaping, plus a synchronous `try_wait()` fast-path in `XWaylandClientData::disconnected()` so already-dead Xwayland processes drop `/tmp/.X{n}-lock` immediately.
- Reified `XWayland` startup lifecycle via `Startup` (`aizome-typestate`).
- Preserved listen backlog `listen(fd, 128)` for concurrent first-connection bursts.

### 2. X11 Window Manager Lifecycle, Performance & HiDPI (`src/xwayland/xwm/mod.rs`, `settings.rs`, `surface.rs`)
- Added `X11Wm::unregister(handle)` to cleanly remove calloop sources (X11 event source, focus-release ping, offer-expiry timer, transfer watchdog, active selection/DnD transfers) before drop.
- Added defaulted `XwmHandler::try_xwm_state(xwm_id)` and `XwmHandler::cancel_move_resize_request(xwm_id, window)` (`_NET_WM_MOVERESIZE_CANCEL`).
- Added `X11Wm::is_xdnd_active()`, `X11Wm::has_active_offer()`, `X11Wm::connected_client_pids()` (via `XResQueryClients` + `XResQueryClientIds`), `X11Wm::set_xft_dpi(dpi)`, `X11Wm::set_xresources(&[(&str, &str)])`, `X11Surface::size_inc()`, and `X11Surface::kill_client()`.
- Broadcast ICCCM §2.8 `MANAGER` `ClientMessage` when acquiring or reclaiming `_XSETTINGS_S0`, and added batched `XSettings::set_batch` updates.
- Fixed upstream `X11Wm::set_randr_primary_output` deafness bug (updating `self.randr_primary` directly without poisoning `sequences_to_ignore`, eliminating duplicate `randr_get_output_primary` round-trip and non-UTF-8 panics); flushed `ungrab_server` in `MapRequest`/`UnmapNotify` guards and required direct ARGB8888 `PictFormat` + flush in `X11Wm::set_cursor`.
- Tracked the freshest non-zero X11 server timestamp from received X11 events (primed by `PropertyNotify` on `WM_S0`) and delivered it in `WM_TAKE_FOCUS` instead of `CurrentTime` (0).
- Scaled `reparent_window` coordinates by `client_scale` on `UnmapNotify`, reset transient ping/configure/sync-alarm state on withdraw (`reset_on_withdraw`), and cleared stale `net_state` on `MapRequest` for clean XID reuse.
- Guarded `X11Surface::key` against `WmInputModel::None` surfaces.
- Performance & power hardening:
  - Gated `GetAtomName` diagnostics on `TRACE`/`DEBUG` and hoisted `TEXT_PLAIN_UTF8` into `Atoms`.
  - Pre-indexed live windows in `update_stacking_order_impl`, computed reorder ops before `GrabServer`, and skipped `GrabServer`/`flush` when `ops.is_empty()`.
  - Dropped redundant `get_geometry` round-trip on `CreateNotify` and trimmed OR `CreateNotify` `update_properties`.
  - Lazily armed `_NET_WM_SYNC_REQUEST` alarms only when sending sync requests and disarmed when settled (stopping idle wakeups on GTK/Qt/Chromium repaints).
  - Bounded `_NET_WM_OPAQUE_REGION` fetches (`MAX_OPAQUE_REGION_U32S = 4096`), moved them out of `wl_surface.commit` into `PropertyNotify`, and fast-pathed `register_opaque_regions_hook` & `register_deferred_sync_hook`.
  - Skipped redundant `WM_STATE` writes in `set_hidden` when `change_net_state` reports no change, and cancelled `offer_expiry_timer_token` immediately on `XdndFinished`.
- Ignored `BadWindow` quietly (via `reply_unchecked`) in `CreateNotify` and `MapRequest` for short-lived X11 windows destroyed before WM inspection.
- Fixed swapped doc comments on `X11Wm::update_stacking_order_downwards` (top → bottom) and `X11Wm::update_stacking_order_upwards` (bottom → top).

### 3. Bidirectional XDND, Grab Safety & Nested `XdndAware` Support (`src/xwayland/xwm/dnd.rs`, `src/input/dnd/mod.rs`, `src/input/dnd/grab.rs`)
- Added `DndFocus::is_x11_surface(xwm)` and required `ClickGrab` / `TouchDownGrab` owned by an X11 surface of the XWM before accepting an X11 `XdndSelection` drag takeover (preventing Wayland grab hijacking), and removed `Seat`/pointer/touch/XWM unwrap panics.
- Added `TargetEndpoint` branded type enforcing `XdndProxy` resolution, per-drag `endpoint_cache`, and recursive `find_xdnd_endpoint` child traversal (up to 32 levels, including on queued `XdndStatus` positions) so Wayland→X11 drops reach nested `XdndAware` child windows (e.g., VST3 plugin editors inside DAWs, Sekka PR #352).
- Reified Wayland→X11 offer lifecycle in `OfferPhase` (`aizome-typestate`):
  - Restricted `retarget` to hover states (`HoverIdle | HoverAwaitingStatus`).
  - Supported optimistic early drops released before the first `XdndStatus` (`received_status == false` → `DroppingAwaitingStatus` → `XdndDrop` on accept or `XdndLeave` + cancel on reject).
  - Added timer-based stale offer expiry (`OFFER_FINISH_TIMEOUT = 5 s` via `X11Wm::arm_offer_expiry`) so unresponsive X11 drop targets cannot hang Wayland drag sources or wedge subsequent X11 drags.
- Reified X11→Wayland drag lifecycle in `DragPhase` (`aizome-typestate`), fixing the `IsAlive` tautology, drop-ordering races, and `XdndActionAsk` mapping; added `DnDGrab::alive()`.
- Allocated per-transfer `InputOnly` requestor windows in `request_x11_dnd_transfer` and armed the transfer watchdog so stalled X11 DnD sources do not leak windows/fds.
- Saved `pending_focus` in `DnDGrab` so Wayland `enter` fires immediately when `XdndEnter` populates MIME types without requiring another pointer motion event; guarded `XdndEnter` `pointer.frame` poke to grabbed pointers only.
- Prioritized `text/uri-list` as `primary_mime` when offered and kept `preferred_action` across `XdndStatus` rejections so partial-drop-zone targets recover when the pointer moves onto an accepting zone.

### 4. Selection / Clipboard, Bounds & Interop (`src/xwayland/xwm/selection.rs`, `src/xwayland/xwm/mod.rs`, `src/wayland/selection/`)
- Reified `SelectionOwner`, `SelectionNotifyKind`, `effective_request_property`, and `OutgoingPhase` (`aizome-typestate`), plus `proxy_requested` on `XWmSelection` to eliminate rapid Wayland set+clear stale-proxy races.
- Capped `TARGETS` / `XdndTypeList` at `MAX_TARGETS_ATOMS = 256` with single-RTT pipelined `get_atom_name` resolution, and bounded incoming selection reads to `MAX_SELECTION_BYTES = 64 MiB`.
- Supported bidirectional legacy X11 `STRING` (ISO-8859-1) ↔ UTF-8 transcoding and advertised deduplicated `UTF8_STRING`, literal `text/plain;charset=utf-8`, and `STRING` in `TARGETS`.
- Aborted incoming INCR transfers immediately on `EPIPE`/write error instead of buffering chunks until timeout, and disarmed the transfer watchdog timer when all transfer queues drain.
- Kept `send_fd` blocking (only `recv_fd` `O_NONBLOCK`) per Wayland `wl_data_source.send` contract; subscribed to `PROPERTY_CHANGE` on outgoing INCR requestors; added outgoing INCR backpressure (`PauseReading` / `PostAction::Disable`); fixed incoming INCR `get_property(delete=false)` truncation; replaced `Vec::split_off` with `VecDeque<u8>`; redacted clipboard bytes in `Debug`.
- Added `current_data_device_selection_mime_types` and `current_primary_selection_mime_types` seat helpers for live lazy-start selection sync.

### 5. Wayland Protocol & Input Patches Carried in Fork
- **Data-source `target` forwarding (`src/wayland/selection/data_device/source.rs` — Smithay#2267):** Forward `wl_data_offer.accept` to `wl_data_source.target` so Wayland drag sources receive MIME acceptance feedback.
- **Input-method stale commit fix (`src/wayland/input_method/input_method_handle.rs` — Smithay#2215):** Apply `zwp_input_method_v2.commit` using the text input's serial rather than discarding with `done(0)`.
- **Pointer constraints (`src/wayland/pointer_constraints.rs`):** Preserve/fix constraint activation and geometry handling for locked/confined XWayland and Wayland surfaces.
- **`xwayland-keyboard-grab-v1` panic guard (`src/wayland/xwayland_keyboard_grab.rs`):** Guard `Seat::from_resource(&seat)` instead of unwrapping.
- **XSync & `xwayland-shell-v1` hardening (`src/xwayland/xwm/surface.rs`, `src/wayland/xwayland_shell.rs`):** Reified `_NET_WM_SYNC_REQUEST` tracking in `SyncTracker` (`aizome-typestate`), guarded `_XWAYLAND_ALLOW_COMMITS` + `sync_timeout_alarm` rollback via `Unsettled`, and reified `xwayland-shell-v1` rendezvous in `SerialRendezvous`.

## Running Fork Unit & `compile_fail` Doctests

Because `smithay` is excluded from Aizome's Cargo workspace (so Smithay's dev-dependencies don't enter `desktop/aizome/Cargo.lock`), run its tests via `--manifest-path` inside `nix develop .#aizome` and clean the temporary lockfile/target afterward:

```bash
cd desktop/aizome
cargo test --manifest-path smithay/Cargo.toml --lib --features xwayland,wayland_frontend xwayland
RUSTC_BOOTSTRAP=1 cargo test --manifest-path smithay/Cargo.toml --doc --features xwayland,wayland_frontend xwayland::
rm -rf smithay/Cargo.lock smithay/target
```
