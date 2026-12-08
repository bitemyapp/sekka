# Gaming on Sekka

Notes and workarounds for running Windows games through Steam, Proton, and
vkd3d-proton on Sekka, particularly under Aizome on NVIDIA GPUs.

| Guide | Covers |
| --- | --- |
| [World of Warcraft](world-of-warcraft.md) | Battle.net under Steam + Proton, DX12/vkd3d-proton frame-pacing stalls, launcher inheritance, and in-game settings |

## Recommended Steam launch options (NVIDIA + Proton / DX12)

For Direct3D 12 games running under Proton (`vkd3d-proton`) on NVIDIA GPUs under
Aizome, set the following Steam launch options:

```sh
PROTON_ENABLE_WAYLAND=1 VKD3D_DISABLE_EXTENSIONS=VK_NV_low_latency2,VK_KHR_present_wait %command%
```

What each variable does:

- **`VKD3D_DISABLE_EXTENSIONS=VK_NV_low_latency2,VK_KHR_present_wait`**:
  Disables NVIDIA Reflex (`VK_NV_low_latency2`) and `VK_KHR_present_wait` in
  `vkd3d-proton` (`d3d12core.dll`). On NVIDIA under Xwayland without Wayland
  explicit sync, those two extensions can trigger recurring ~90–100 ms stalls on
  the game's main thread (`poll_schedule_timeout` / `hrtimer_nanosleep`) and
  keep `vkd3d-swapchain` spinning in `hrtimer_nanosleep` at 12,000–14,500
  wakeups/s. Disabling them works on stock Valve Proton as well as custom Proton
  builds.
- **`PROTON_ENABLE_WAYLAND=1`**: Switches Wine to its native Wayland driver
  (`winewayland.drv`) on Proton builds that ship it (such as GE-Proton),
  bypassing Xwayland. Stock Valve Proton 11.0 and Proton Experimental do not
  include `winewayland` and stay on `winex11.so`, where this variable is
  harmlessly ignored.

When running a game through a separate Windows launcher added as a non-Steam
game (such as Battle.net), set the launch options on the launcher's Steam
shortcut and **fully exit the launcher** before starting it from Steam. Child
games launched inside the same Wine prefix inherit the container's environment
only after `wineserver` and the launcher restart with it.

## Current Aizome presentation limits on NVIDIA

The workarounds above exist because of three presentation-layer gaps in Aizome
today (measured on an RTX 5090 driving a 3840×2160@240 Hz display):

- **No `wp_linux_drm_syncobj_manager_v1` (explicit sync)**: Without explicit
  sync, Xwayland 24.1's `xwl_present_check_flip` refuses page-flipping on NVIDIA
  GBM and falls back to `present_execute_copy` (a full-screen Glamor GPU blit
  every frame, taking ~11–30% SM on an RTX 5090 at 4K), and Aizome falls back to
  implicit dma-buf synchronization.
- **Custom client cursors disable direct scanout**: Aizome emits client cursor
  surfaces (`CursorImageStatus::Surface`, used by games with custom cursors) as
  `Kind::Unspecified` rather than `Kind::Cursor`
  (`desktop/aizome/crates/aizome-comp-core/src/render.rs`), which prevents
  hardware cursor-plane promotion and fullscreen primary-plane direct scanout,
  requiring a full-screen GLES composition pass every vblank (~4–25% SM at 4K
  240 Hz).
- **No VRR or tearing control yet**: Even if `vrr = "fullscreen"` is set in
  `~/.config/aizome/settings.toml`, DRM VRR and
  `wp_tearing_control_manager_v1` are not yet wired up in Aizome's udev
  backend. Uncapped frame rates below the monitor's fixed refresh rate alternate
  between 1 and 2 vblanks (for example, 4.17 ms and 8.33 ms on a 240 Hz display).
  Until VRR lands, capping in-game FPS to an even divisor of the display refresh
  rate (such as 120 FPS on 240 Hz) gives steadier frame pacing.

## Other checks for frame-time spikes

- **Steam Overlay detail level**: Running the Steam FPS overlay at detail level
  4 adds NVML/CUDA polling in `gameoverlayui` (which `ananicy-cpp` schedules at
  nice +16) alongside `steamoverlayvulkanlayer.so` hooking `vkQueuePresentKHR`.
  If stalls persist after disabling `VK_NV_low_latency2` and
  `VK_KHR_present_wait`, test with the Steam Overlay disabled or set to a lower
  detail level.
- **Close background launchers**: CEF-based launchers left open behind a game
  share the prefix's `wineserver` and hold active GPU surfaces and VRAM.
  Configure launchers to exit automatically when starting a game.
