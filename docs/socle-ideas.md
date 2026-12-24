# Ideas from Socle for Sekka

Notes from reviewing [Socle](https://socle.froment.software/) (website, changelog, design docs in `src/md/`, and Nix library on [GitHub](https://github.com/sachahjkl/socle)) against Sekka's current implementation across Yukimi, Genkan, Settei, and the root flake.

## Context: where Sekka is already ahead

Socle is a NixOS (+ Home Manager) configuration editor and installer built around JSON layers, composable templates, and option-driven UI. On several fronts Sekka is already ahead:

- **Real NixOS compatibility:** Yukimi edits existing `/etc/nixos` flakes and channels losslessly via `rnix` (`yukimi-config`) without forcing a destructive takeover.
- **Store and generation inspection:** `yukimi-store` reads `db.sqlite` directly for exact shared-vs-unique reclaimable disk space, multi-select generation pricing, GC roots, and closure/input diffs.
- **Installer resilience:** Genkan already supports UEFI + BIOS (with 4Kn guards), ext4/Btrfs/XFS, pre-erasure background preparation, embedded reference closures, copy-to-RAM, and verified squashfs ISOs (Socle is UEFI-only, Btrfs-only, and downloads the full system after formatting).
- **Desktop vs. system boundary:** Splitting instant desktop preferences into Settei and declarative system state into Yukimi—plus `yukimi-helper`'s detached `systemd-run` units ([transaction.rs](../apps/yukimi/yukimi-helper/src/transaction.rs)) and `system.preSwitchChecks` session-safety guard ([module.nix](../apps/yukimi/nix/module.nix))—avoids rebuilding NixOS for desktop preferences.

---

## Strongest ideas worth taking for Sekka

### 1. Draft + Batch Review bar across all of Yukimi *(implemented in PR #573)*

- **Socle's idea:** Every edit (adding/removing apps, toggling features, changing desktops, updating inputs) accumulates in a draft with a persistent bottom action bar (`N changes · Discard · Review and apply`). Review lists every pending change in plain English alongside a config diff before doing a single rebuild.
- **Status in Sekka:** Implemented in this PR across Discover, Installed, and Desktops ([draft.rs](../desktop/aizome/apps/yukimi/src/draft.rs), [review.rs](../desktop/aizome/apps/yukimi/src/ui/review.rs), and multi-catalog batch support in [yukimi-helper](../apps/yukimi/yukimi-helper/src/main.rs)). Immediate personal actions (*Try It*, *Install for Me*, *Remove for Me*), preflighted flake/Sekka updates, and generation/store actions remain outside the declarative draft.
- **Follow-ups surfaced during manual testing:**
  - Expose package details / **Install for Me** directly from Discover's featured catalog cards for plain Nixpkgs apps (currently catalog cards only add system-wide, while search results open the details sheet with *Try It* / *Install for Me* / *Add for Everyone*).
  - Show a measuring indicator in History rows and the status line while `Freeable::measure` walks large stores in the background (currently the status bar switches to `Ready` as soon as `Store::load` finishes, leaving collapsed generation rows blank until `Msg::Measured` arrives).

### 2. 60-second "Try before Keep" auto-revert for live switches

- **Socle's idea:** Live switches arm a transient `systemd` timer (`60s`) *first*, then run `switch-to-configuration test` (without updating the system profile or boot menu). Clicking **Keep** commits the profile/boot entry and cancels the timer; clicking **Go back**—or losing display, network, or session—lets systemd automatically revert. If a trial reverts, the built store path is retained so retrying skips the build.
- **Gap in Sekka:** `yukimi-helper` protects against display-manager, `logind`, and graphics changes by forcing `--mode boot` ([module.nix](../apps/yukimi/nix/module.nix), [yukimi-helper/src/main.rs](../apps/yukimi/yukimi-helper/src/main.rs)), which avoids killing active sessions. For other live switches and rollbacks, it immediately commits the profile and runs `switch-to-configuration switch`.
- **Sekka fit:** Add a `try` / `keep` / `revert` verb pair to `yukimi-helper` using the existing transient `systemd-run` pattern in [transaction.rs](../apps/yukimi/yukimi-helper/src/transaction.rs) for risky live changes—especially valuable if Yukimi grows to manage networking, firewall, SSH, or system services.

### 3. Evolve `programs.yukimi.choices` toward declaration-driven system pages + read-only Option Inspector

- **Socle's idea:** Modules declare `socle.ui.pages` pointing at NixOS option paths; Nix exports each option's `type`, `description`, `default`, `enum`, and `definitionsWithLocations` so UI controls cannot drift from modules and every option shows *who set it*. An **All settings** view indexes `nixosOptionsDoc` (`optionsJSON`) so users can search every option of their host, with a **"Set it in code"** button that scaffolds a snippet in their editor for non-trivial options.
- **Gap in Sekka:** Sekka already has the seed of this in `programs.yukimi.choices` ([module.nix](../apps/yukimi/nix/module.nix)), which Settei's Startup pane already hooks into ([startup.rs](../desktop/aizome/apps/settei/src/panes/general/startup.rs)), but it currently duplicates option metadata manually and only covers desktops, login screen, boot splash, and terminal shell. Common system toggles (SSH, Tailscale, firewall, printing/scanning, `calamares.tuning.enable`, `allowUnfree`, GC retention) aren't exposed post-install.
- **Sekka fit:**
  - Let `programs.yukimi.choices` (or grouped pages) derive `type`, `enum`, and `description` directly from `options.<path>` and cover a curated set of post-install system toggles.
  - Add an optional read-only **System Options** browser backed by `nixosOptionsDoc` + `definitionsWithLocations` ("set by Sekka", "set in `configuration.nix`", "set in `yukimi.nix`"), with an "Open in Sumi" action. This aligns with Yukimi's goal of demystifying NixOS without forcing JSON configuration.

### 4. One-command interactive tryout VM (`nix run github:bitemyapp/sekka#vm`)

- **Socle's idea:** `nix run github:sachahjkl/socle#vm` boots a real KVM NixOS VM seeded with `/etc/socle` pointing to local `path:` store copies embedded via `virtualisation.additionalPaths`, so anyone on Linux with Nix can test-drive the desktop and real rebuilds in one command without downloading or flashing an ISO.
- **Gap in Sekka:** [flake.nix](../flake.nix) exposes `update`, `push-cache`, and `publish-nightly` apps, and `respin-tools qemu-test` is dev/qualification tooling—there is no one-liner interactive VM app for prospective users or quick contributor testing.
- **Sekka fit:** Expose `apps.x86_64-linux.vm` booting an installed Aizome + Yukimi system with `/etc/nixos` seeded from `self` and `virtualisation.additionalPaths`, so Yukimi evaluates and switches for real inside the VM with zero network downloads.

### 5. Real desktop previews + embedded app icons in Genkan & Yukimi

- **Socle's idea:** Desktop cards show compact real previews beside descriptions; a build-time tool packs AppStream/project icons for popular apps into one offline image atlas with a recorded license manifest ("App icon notices" in About), decoded once on a worker and falling back to monograms for everything else.
- **Gap in Sekka:** Genkan's Desktop page ([desktop.rs](../installer/genkan/ui/src/view/desktop.rs)) and Yukimi's Discover ([discover.rs](../desktop/aizome/apps/yukimi/src/ui/discover.rs)) use letter monograms, even though Sekka already maintains VM screenshots of Aizome, Tatami, Plasma, and GNOME in `docs/images/sekka/`.
- **Sekka fit:** Reuse scaled thumbnails of Sekka's own desktop screenshots in Genkan and Yukimi's Desktops page, and consider an offline icon sheet (with provenance in `NOTICE`) for the curated catalog apps in [applications.json](../installer/genkan/rust/src/applications.json) and Yukimi's catalog.

### 6. Per-package unfree approval (`allowUnfreePredicate`) when `allowUnfree = false`

- **Socle's idea:** Instead of all-or-nothing `allowUnfree = true`, installing an unfree package appends its name to an allowlist passed to `nixpkgs.config.allowUnfreePredicate`.
- **Gap in Sekka:** If a user opts out of unfree software in Genkan ([config.rs](../installer/genkan/rust/src/config.rs)), Yukimi's Discover disables installing any unfree app ([discover.rs](../desktop/aizome/apps/yukimi/src/ui/discover.rs)).
- **Sekka fit:** Keep Genkan's simple `allowUnfree` toggle, but when it is `false`, let Yukimi offer "Allow & add `<pkg>`" by maintaining a named allowlist in `yukimi.nix` wired to `nixpkgs.config.allowUnfreePredicate`.

---

## Smaller high-ROI UX & engineering wins

- **Scrollable, selectable build log in Yukimi:** [job.rs](../desktop/aizome/apps/yukimi/src/ui/job.rs) currently renders only the last 14 lines (`LOG_SHOWN = 14`), non-scrollable and non-selectable. Retaining ~4,000 lines, pausing auto-scroll when the user scrolls up, supporting Shift-click range selection + copy, and keeping the full log accessible after failures would make build diagnostics much easier.
- **Human-readable generation labels in History:** Yukimi snapshots `/etc/nixos` into `/var/lib/yukimi/configurations/generation-<n>`, but [history.rs](../desktop/aizome/apps/yukimi/src/ui/history.rs) only displays `Generation N · age · NixOS · kernel`. Recording a short operation summary ("Updated Sekka", "Installed Steam", "Applied 4 changes") alongside each saved generation—and passing `-c commit.gpgsign=false` if ever auto-committing in user git repos so GPG signing doesn't break root helper runs—makes History scannable at a glance.
- **Determinate Nix telemetry & scheduled GC/store optimisation:**
  - Socle explicitly disables Determinate Nix telemetry (`DETSYS_IDS_TELEMETRY = "disabled"`, `NIX_SENTRY_ENDPOINT = ""` on `nix-daemon`). Worth making an explicit policy decision in Sekka.
  - Sekka has reactive low-space GC (`min-free = 5 GB`, `max-free = 20 GB` in [store-space.nix](../installer/genkan/rust/system/store-space.nix)), and `reclaim.rs` already accounts for hard-linked optimised stores, but Sekka does not currently enable `nix.optimise.automatic` or an optional scheduled retention policy ("keep last N generations") linked to Yukimi's Storage/History cleanup.
- **Built-in failure/state debug drawer for `--sample` / preview mode:** Socle's `Ctrl+Alt+Shift+D` debug panel lets developers jump to any installer step or inject simulated eval/build/network/install failures through the real UI state machines without touching a VM. Adding a similar panel to Yukimi `--sample` and Genkan preview would speed up edge-case UI testing.
- **Embedded "What's new" after updates:** Showing release/nightly highlights inside Yukimi (or right after an update completes) pairs nicely with Settei's existing About + Copy Details ([about.rs](../desktop/aizome/apps/settei/src/panes/general/about.rs)).

---

## Strategic ideas worth weighing (optional)

- **Opt-in Flathub + Bazaar toggle:** Two clean patterns from Socle's Flatpak module if Sekka adds first-class Flatpak support: (1) shipping `/etc/flatpak/remotes.d/flathub.flatpakrepo` declaratively so Flathub works on first launch without a boot-blocking service, and (2) using `ExecCondition = curl -fsSI --max-time 8 https://dl.flathub.org/repo/summary` in the daily update timer so offline runs skip cleanly instead of failing the unit.
- **Exportable setup / CLI headless install:** Genkan's Rust backend (`installer/genkan/rust/`) is already decoupled from `installer/genkan/ui/`. A lightweight "Export Sekka choices" (stripping disk UUIDs, hardware, users/secrets) or a CLI wrapper around `InstallPlan` for unattended/SSH installs would be straightforward if multi-machine reproducibility becomes a priority.
- **`nixos-facter`:** Worth watching as a structured-JSON alternative to `nixos-generate-config` (`hardware.facter.reportPath`), though Genkan's explicit UUID-pinned storage generation is already solid.

---

## Ideas from Socle to skip

- **JSON layers instead of Nix files:** Socle's `system.json` / `hosts/<host>.json` layer system requires a custom priority ladder (`89/90/95–99`), makes hand-written Nix in `custom/*.nix` second-class without `mkForce`, and cannot coexist cleanly with an existing NixOS configuration. Sekka's lossless `rnix` editing + `yukimi.nix` is a strictly better foundation.
- **Replacing Sekka's boot splash with `bootvine`:** Sekka's crest splash + `Esc` to inspect live messages + LUKS prompt already balances polish and debuggability.
- **Moving live desktop preferences into NixOS rebuilds** or **dropping "Install for Me" (`nix profile`)**: Both would regress everyday responsiveness compared to Settei + Yukimi's three-tier model (try / for you / for everyone).
