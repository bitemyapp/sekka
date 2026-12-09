---
name: sekka-nix-overlays
description: Rules and checklists for carried Nixpkgs overlays, self-retiring backports, and NixOS VM startup checks in Sekka. Load before adding or editing files in `nix/overlays/`, `modules/*-fix*.nix`, `installer/genkan/rust/src/catalog-package.nix`, or `nix/*-test.nix`.
---

# Sekka Carried Overlays & VM Startup Checks

## Guiding principle: prove red before green
When fixing a review finding or recurring failure class, first add an automated guard (`checks.x86_64-linux.overlay-contracts`, `checks.x86_64-linux.repo-guards`, or a targeted VM/unit check) that fails against the broken state, verify it goes red, and only then apply the fix and verify it turns green.

## Carried overlays and self-retiring backports
1. **Never pin a sub-derivation (`unwrapped*`) in `.override` inside an overlay.**
   Passing `unwrappedDiscord = ...` into `upstream.override` sticks inside `final.<pkg>`'s override arguments, breaking sibling packages defined via `pkg.override { pname = ...; }` (e.g. `discord-ptb`, `discord-canary`, `discord-development`) and making downstream user overrides (`withVencord`, `withOpenASAR`, `useFHSEnv = false`, `commandLineArgs`) silently inert.
   - Prefer `prev.<pkg>.overrideAttrs` directly when patching a single derivation.
   - For wrapper packages that construct an inner derivation via `callPackage`, wrap `callPackage` using `upstream.override (old: { callPackage = fn: args: ...; })` so every sibling channel and downstream `.override` rebuilds its inner derivation through the fix.
2. **Honor conditional feature flags in self-retiring backports.**
   Never key a step-aside check solely on an artifact upstream emits conditionally (e.g. `postInstall` under `optionalString disableUpdates`). Check an unconditional upstream signal too (such as `nativeBuildInputs` or version) and respect feature flags (`args.disableUpdates or true`) inside the backport.
3. **Cover both package sets when an app is in the catalog.**
   Installed Sekka systems supply catalog apps from `applicationPkgs` (`installer/genkan/rust/src/catalog-package.nix`, shared with `nix/applications.nix`) and standalone/Yukimi packages from `pkgs` (`modules/*-fix*.nix` + `nix/overlays/*.nix`, exposed via `overlays.default`). Share one repair function across both.
4. **Document every carried override and fix module in `DEVELOPERS.md`.**
   Name every `nix/overlays/*.nix` (excluding `default.nix`) and `modules/*-fix*.nix` by exact relative path alongside its verification check and removal condition. Enforced by `checks.x86_64-linux.repo-guards`.

## NixOS VM startup checks
1. **Reuse `installedUnfreePkgs` instead of `installed.extendModules`.**
   Never call `installed.extendModules { modules = [ { nixpkgs.config.allowUnfree = true; } ]; }` in a check — that pays a full extra NixOS evaluation on every `nix flake check`. Reuse `installedUnfreePkgs` from `flake.nix`. Enforced by `checks.x86_64-linux.repo-guards`.
2. **Use `tests/vm_helpers.py` and `nix/vm-keyring.nix`.**
   - Use `assert_no_coredumps(machine)` (unfiltered `coredumpctl list`) after every launch — never `coredumpctl list <comm>` where `<comm>` exceeds Linux's 15-byte `TASK_COMM_LEN - 1` limit (enforced by `repo-guards`).
   - For keyring-dependent apps, import `nix/vm-keyring.nix` (which applies `modules/gnome-keyring-fixes.nix`) and use `keyring_session_shell_command()` so `gnome-keyring-daemon --unlock` is never silenced with `|| true` and `org.freedesktop.secrets` bus ownership is asserted before launch (enforced by `repo-guards`).
   - Use `run_logged_probe(...)` so readiness/failure predicates evaluate against the full stream (truncating only the diagnostic tail) with a generous readiness deadline (`>= 120` s) and `globalTimeout >= 900`.
3. **Keep derivation store inputs narrow.**
   Reference individual files (`${../tests/vm_helpers.py}`) rather than whole directories (`${../tests}`).

## Required checks before pushing
Run these checks (on the dedicated build workstation when available):
- `checks.x86_64-linux.overlay-contracts`
- `checks.x86_64-linux.repo-guards`
- `checks.x86_64-linux.pr-ci`
- The component's own VM/package checks (e.g. `checks.x86_64-linux.discord-startup`, `checks.x86_64-linux.applications`, `checks.x86_64-linux.application-platforms`)
- `nix flake check --no-build --no-update-lock-file` and `nix fmt -- --check` on touched `.nix` files
