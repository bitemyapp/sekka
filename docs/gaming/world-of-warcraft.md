# World of Warcraft on Sekka

Recommendations for running World of Warcraft (Retail, Classic, or WoW Forever)
through the Battle.net launcher added as a non-Steam game under Steam + Proton
on Sekka.

## Steam launch options

Set the launch options on the **Battle.net** non-Steam shortcut in Steam:

```sh
PROTON_ENABLE_WAYLAND=1 VKD3D_DISABLE_EXTENSIONS=VK_NV_low_latency2,VK_KHR_present_wait %command%
```

1. **Exit Battle.net completely** before relaunching from Steam. `Battle.net.exe`
   and `Wow.exe` share the same Proton container (`pv-adverb` and `wineserver`),
   so `Wow.exe` inherits Battle.net's Steam launch options only once Battle.net
   and its `wineserver` have been restarted cleanly.
2. **`VKD3D_DISABLE_EXTENSIONS=VK_NV_low_latency2,VK_KHR_present_wait`** is the
   key fix on stock Valve Proton (`Proton 11.0` / `vkd3d-proton`). On an RTX
   5090 + Ryzen 7 9800X3D running WoW Forever in DX12 (`GxApi "D3D12"`) under
   Aizome/Xwayland, disabling these two extensions eliminated recurring 87–96 ms
   main-thread freezes (~100 ms / 10 FPS spikes) and cut `vkd3d-swapchain`
   context switches from ~14,500/s (`hrtimer_nanosleep`) to ~2,770/s.
3. **`PROTON_ENABLE_WAYLAND=1`** is ignored by stock Valve Proton 11.0 (which
   does not ship `winewayland.drv` and remains on `winex11.so`), but enables
   native Wayland automatically if you switch the shortcut to a Wayland-enabled
   Proton build such as GE-Proton.

## In-game and Battle.net settings

- **Disable Reflex in `Config.wtf`**: By default WoW logs
  `GxLowLatencyMode: AutoDetect` in `Logs/gx.log`. To match the launch option
  cleanly in-game, set:

  ```text
  SET GxLowLatencyMode "0"
  ```

- **Avoid Dynamic Render Scale thrashing and fixed-refresh judder**: Until
  Aizome implements VRR and tearing control (see [Gaming on Sekka](README.md#current-aizome-presentation-limits-on-nvidia)),
  uncapped framerates below a 240 Hz refresh rate alternate between 1 and 2
  vblanks. Setting `SET targetFPS "0"` and capping `maxFPS` to an integer
  divisor of your refresh rate (for example, `SET maxFPS "120"` on 240 Hz)
  keeps frame delivery consistent and leaves GPU headroom.
- **Exit Battle.net on game launch**: In Battle.net *Settings → App → On Game
  Launch*, choose **Exit Battle.net completely** so its Chromium/CEF renderer
  does not stay mapped behind WoW sharing `wineserver` and VRAM.
- **Watch heavy Lua addons**: Separate from Vulkan/Xwayland pacing, large Lua
  heaps and per-frame or high-frequency addon tickers (or addons throwing Lua
  taint errors) can still cause 30–45 ms pure-CPU stalls on WoW's main thread.
  If periodic stutters remain after applying the Proton launch options, test
  with heavy addons disabled to separate Lua garbage-collection pauses from
  graphics pacing.
