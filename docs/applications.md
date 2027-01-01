# Optional applications

The installer presents 41 choices with checkboxes, categories, search and short
descriptions. fish is no longer one of them: it comes with Aizome
(`calamares.fish`; see DEVELOPERS.md), and systems that chose it keep it.
Firefox starts selected. Empty selection is supported. The review screen lists
the normalized selection, and the privileged helper validates it again.
Unknown IDs, duplicate requests and proprietary selections without
unfree-software consent are rejected before disk writes.

The catalog lives in the pinned installer's `applications.json`, shared by its
Rust UI/parser and generated NixOS module. Each installed system retains that
catalog and `applications.nix` beside its flake. `/etc/installer-applications.json`
records selected IDs and exact package versions and store paths.

## Sources

All sources are pinned in `flake.lock`. Adding the application inputs preserves
the existing base Nixpkgs, Determinate and FlakeHub CLI revisions. The application
pins were selected on 2026-10-04:

| Source | Pin | Use |
| --- | --- | --- |
| [NixOS/nixpkgs](https://github.com/NixOS/nixpkgs) | `a7868a727837f3c09cee2ce0ca671c76b1589fed` | Browsers, editors, terminals, developer tools, productivity, communication and media |
| [Numtide llm-agents.nix](https://github.com/numtide/llm-agents.nix) | `372f0337e8170e55ff0c017cd43ab73b02a062ad` | Codex, ChatGPT, Claude Code, Claude Desktop, OpenCode, T3 Code and Antigravity |
| [oh-my-pi upstream](https://github.com/can1357/oh-my-pi) | Tracks `main`; exact revision in `flake.lock` | oh-my-pi |
| [bitemyapp/superluminal-nix-linux](https://github.com/bitemyapp/superluminal-nix-linux) | `eacbc06314c5c590e2cc74d95d082911759b59f0` (1.0.7705.679-alpha), added 2026-10-16 | Superluminal |
| [bitemyapp/tracy-flake](https://github.com/bitemyapp/tracy-flake), forked from [Quince-Pie/tracy-flake](https://github.com/Quince-Pie/tracy-flake) | `1f0bf6eaee8e965848274caa7f4ab6d2ff877f97` (0.14.1), added 2026-10-16 | Tracy Profiler |
| [bitemyapp/uta](https://github.com/bitemyapp/uta) | `6281c579fa213294327afc8be5fdb6711b528925`, updated 2026-11-05 | Uta for YouTube Music, with RustyPipe |
| [bitemyapp/sekka-edu](https://github.com/bitemyapp/sekka-edu) | `be963436ad9a640678d4e8e5b5daff7c3fe0d005`, added 2026-12-29 | Sekka Kids, Anzan and Ondoku (Edutainment) |

The AI definitions use upstream release artifacts or source and adapt them for
NixOS. The ChatGPT and Claude entries package their official Linux applications;
they are not unofficial web wrappers. Their vendor-supported Linux distributions
and this community NixOS packaging have different support scopes. Account login
is performed by the user after installation. oh-my-pi follows upstream `main`,
including unreleased changes, so the nightly's `nix flake update` advances it
without manually selecting release tags. The lock still pins every build to
an exact revision; publication retains the nightly's checks and cache gates.

Antigravity is one choice for two of numtide's packages: Google's desktop app
(`antigravity-hub`, which installs the `antigravity` command and its launcher
entry) and its terminal assistant (`antigravity-cli`, the `agy` command). Both
repackage Google's Linux binaries, so the choice needs unfree-software consent.
Its catalog entry has `preload: false`, as Uta's does: neither package is on
the ISO, and choosing it, from the ISO too, needs a network connection. Sekka's
binary cache publishes only what anyone may redistribute, so both come from
numtide's cache (about 0.9 GiB unpacked), or are repackaged on the machine from
Google's downloads when that cache lacks the locked build. `agy` skips its own
updater in the read-only store; new versions arrive with Sekka's updates. The
desktop app opens natively on Wayland.

OrbStack is macOS-only. At the user's request its Linux replacement is Docker
Engine + Compose. Thunderbird, KeePassXC and Gemini CLI are absent.

## Development tools

Development build tools includes GCC's C/C++ compilers and libc headers, Make,
binutils, CMake, Ninja, pkg-config, Git and patch. This covers the usual
`build-essential` role with common additional build drivers; projects can still
need their own libraries or a Nix development shell.

Every choice that brings Git (build tools, Lazygit and the GitHub CLI) also
brings Git LFS, through `programs.git.lfs`. Its filter is in `/etc/gitconfig`
for every account, so LFS files clone as their contents rather than pointer
files without anyone running `git lfs install`. Git LFS adds each repository's
hooks itself when its filter first runs there.

Selecting Rustup also selects and locks the build-tools checkbox. Deselecting
Rustup makes that checkbox optional again. Nixpkgs provides the NixOS-compatible
Rustup wrapper. Run `rustup default stable` after installation to download a
toolchain. Rustup is intentionally not accompanied by a conflicting system-wide
`rustc`/`cargo` package.

Zed looks for rust-analyzer on PATH first. Nixpkgs' Rustup puts a proxy there
that fails until the toolchain has the component, so Zed downloads GitHub's
build instead. That build runs, like the other programs editors download
([DEVELOPERS.md](../DEVELOPERS.md#programs-built-for-other-distributions)).
`rustup component add rust-analyzer` makes Zed use the toolchain's own.

Superluminal and Tracy are profilers packaged by other flakes, which Sekka
takes as inputs and builds with the applications' Nixpkgs; the catalog lists
them as Sekka's own packages (`"source": "sekka"`). Superluminal repackages
the vendor's proprietary Linux alpha, so it needs unfree-software consent and
a trial or license. Superluminal's developers gave permission to modify and
redistribute it (to Sekka's author, on X, in October 2026), so it is on the
installation media like every other catalog application. A daily workflow in the
[superluminal-nix-linux fork](https://github.com/bitemyapp/superluminal-nix-linux)
adds each new release from superluminal.eu once it builds, and Sekka's nightly
input update picks it up. Superluminal ships no Qt Wayland plugin and runs
through XWayland. Capturing starts its capture service through `pkexec`, so it
needs the setuid wrapper (Yukimi's module enables it) and a graphical polkit
agent: Tatami starts hyprpolkitagent and the full desktop environments bring
their own, but the plain Hyprland session starts none. Sekka's tuning sets
`kernel.kptr_restrict` to 2, which Superluminal names as the reason captures
lack kernel symbols; a system that needs them can set it to 1 with
`lib.mkForce`. Tracy comes from a
[fork of Quince-Pie's tracy-flake](https://github.com/bitemyapp/tracy-flake)
that nothing updates on its own, so upstream changes reach Sekka's nightly only
once they are reviewed and pushed there. Tracy's profiler runs natively on
Wayland. Its network protocol changes between releases, so a program must be
built with the same Tracy client version as the installed profiler; Nixpkgs
keeps older versions as `tracy_0_13` and the like. Tracy is free and compiled
from source, so `push-cache` publishes it.

Uta, a YouTube Music client from [bitemyapp/uta](https://github.com/bitemyapp/uta),
draws its windows with Aizome's widget kit. Sekka takes Uta's source and
builds it with Uta's own package definition and the applications' Nixpkgs, but
with the kit and Sukumo from `desktop/aizome` rather than the
Aizome repository Uta's flake names (`nix/uta.nix`). `flake.nix` names Uta's
revision, so the nightly's input update doesn't move it: a Uta built for a
different Aizome would fail the nightly's checks and hold back every other
input. New pins come from a `sekka` branch of bitemyapp/uta whose
`Cargo.lock` matches the kit and Sukumo here, so Uta's own flake on its
`main` is unaffected; DEVELOPERS.md describes moving the pin and re-pinning
when a kit or Sukumo change needs a new Uta `Cargo.lock`. RustyPipe handles
public browsing and anonymous or Premium playback; ytmusicapi and yt-dlp from
the applications' Nixpkgs handle account operations and playback fallback.
Uta's windows are Wayland only, so it runs in every Sekka desktop but Xfce,
whose session is X11. Connecting an account saves its session in the desktop
keyring, which every Sekka desktop runs.

Uta appears in Genkan and Yukimi's Discover but is not selected by default.
Its catalog entry has `preload: false`: neither its package nor its precache
path list is added to the ISO. Selecting it requires a download, so installing
it, from the ISO too, needs a network connection; if the binary cache lacks the
build, Nix builds it from the pinned sources. The free-application binary cache
still includes Uta independently of the ISO's preload list.

The RustyPipe build is GPL-3.0-only, with its notices included in the package;
it is free software and does not require proprietary-software consent.
Listing a separate application does not link its code into Genkan or Yukimi.
Optional downloads still require the corresponding source and notices when
distributing binaries; excluding the package from an ISO does not waive those
requirements. See [GPLv3 section 6](https://www.gnu.org/licenses/gpl-3.0.html#section6).
The package's `share/doc/aizome-uta/SOURCE` names Uta's repository and
revision and Sekka's recipe, `nix/uta.nix`, and points to the `sekka` input of
`/etc/nixos/flake.lock` for the Sekka revision. Sekka's binary cache publishes
the exact sources beside every Uta build it serves: the Uta pin with its
vendored RustyPipe, the Aizome kit and Sukumo it was built with, and that recipe
(`nix build .#uta.source` collects them). Uta's `Cargo.lock` names its
crates.io sources by checksum.

Docker runs as the installed user's rootless service, with a persistent user
manager and its socket selected in the user environment. The user is not added
to the privileged `docker` group. Compose is installed with the engine.

## Edutainment

The **Edutainment** section in Genkan and Yukimi's Discover offers three
first-party applications from [bitemyapp/sekka-edu](https://github.com/bitemyapp/sekka-edu):

- **Sekka Kids** (`sekka-kids`): kids' profiles, daily time limits, and activity
  reports across Sekka's edutainment apps, for grown-ups.
- **Anzan** (`anzan`, package `sekka-anzan`): mental abacus (soroban) practice
  for kindergarten and first grade.
- **Ondoku** (`ondoku`, package `sekka-ondoku`): reading buddy — read aloud to
  Fumi the owl, who listens with Whisper `base.en` and helps with tricky words.

Installing any of the edutainment apps always installs **Sekka Kids**
regardless. `anzan` and `ondoku` declare `"requires": ["sekka-kids"]`, which
Genkan's UI and parser, Yukimi's Discover/Installed UI, and `yukimi-helper`'s
selection validation all enforce (selecting Anzan or Ondoku selects and locks
Sekka Kids; removing Sekka Kids is blocked while an edutainment app remains
installed). In addition, `installer/genkan/rust/src/applications.nix`
automatically includes `sekka-kids` whenever any Edutainment app is present in
`calamares.applications`, even if `configuration.nix` was edited by hand.

Like Uta, Sekka builds `sekka-edu` from a pinned revision against `desktop/aizome`
(Aizome's kit, Sukumo, and Koe) with the applications' Nixpkgs (`nix/sekka-edu.nix`).
The Rust workspace builds once into split outputs and wraps each app into its own
package (`sekka-kids`, `sekka-anzan`, `sekka-ondoku`) so each installs only its
own binary, desktop entry, icon, and runtime dependencies (only Ondoku pulls
OpenBLAS, Whisper `base.en`, and Andika). Two packaging patches adapt the pinned
revision to Sekka's current `aizome-kit` widget types
(`nix/patches/sekka-edu-aizome-kit.patch`) and `sherpa-onnx` 2.0's C ABI and
pre-phonemized Kokoro input via `espeak-ng`
(`nix/patches/sekka-edu-sherpa-onnx-2.patch`); the build runs `sekka-voice`'s
real Kokoro speech test in `postCheck` to verify neural voice synthesis against
the packaged `sherpa-onnx`.

All three entries are free (`MIT OR Apache-2.0`), Wayland-only (so they run in
every Sekka desktop except Xfce), not selected by default, and marked
`preload: false` so the live ISO does not carry the Kokoro/Whisper models.
Because they are free, `push-cache` and `installed-systems` publish them to
`cache.sekka.computer`.

## Sign-ins and the keyring

Chromium and Electron seal cookies, saved passwords and Electron's
`safeStorage` with a key kept in the keyring of a desktop they recognise:
GNOME Keyring in GNOME, Xfce or Cinnamon, KWallet in Plasma. In a desktop they
don't recognise (Tatami, Hyprland, Aizome) they fall back to a fixed key, which
Electron's `safeStorage` reports as no encryption. Claude and ChatGPT then keep
no sign-in between launches.

Every Sekka desktop runs GNOME Keyring, unlocked at login, so the catalog's
Chromium, Chrome, ChatGPT, Claude, VS Code, Obsidian, Discord and Slack start with
`--password-store=gnome-libsecret` everywhere except Plasma
(`installer/genkan/rust/src/keyring.nix`). They keep a sign-in across launches
and logins, and what they sealed with the fixed key still opens.

- **Signal** records the keyring it used and won't open its messages if that
  changes, so its launcher selects the backend recorded in the profile when
  that service is available on the session bus, and uses GNOME Keyring for
  new profiles in every desktop, Plasma included. Non-Plasma systems do not
  install KWallet. If a profile created under Plasma (`kwallet6`) is opened
  after Plasma is removed, the launcher leaves `--password-store` unset so
  Signal reports the missing keyring instead of offering "Delete and Restart"
  (choosing "Delete and Restart" in any Signal error removes your messages
  from this computer). The launcher never moves or rewrites keys or databases.
- **Bitwarden** reaches the keyring by itself.
- **Antigravity** is left out: `agy` refuses a flag it doesn't know, and the
  desktop app makes no use of `safeStorage`.
- **The ISO:** its per-application closures carry the same wrapped packages, so
  offline installations find them on the medium.

## Preparation and regression checks

The ISO includes a read-only store closure of application packages whose catalog
entries permit preloading (the default when `preload` is absent).
They become installed applications only when selected. Before changing the
target disk, the helper resolves the selected closure against the immutable
lock, keeps it rooted, and checks target capacity against that closure plus a
24 GiB reserve for the base system and installation workspace. Package-resolution
failures stop before erasure.

`nix flake check` evaluates all choices and none, builds the offline package
cache, and checks that Uta and Sekka Edu (`sekka-kids`, `anzan`, `ondoku`) are
selectable while absent from that cache, the live session and ISO precache
lists (`uta-installation`, `sekka-edu-installation`), that selecting Anzan or
Ondoku installs Sekka Kids regardless, and that Uta's build has RustyPipe, its
notices and its source note (`uta-rustypipe`). The rootless
builder's additional configuration matrix evaluates
actual Rust-generated configurations for every choice, all, none and free-only,
including dependency normalization, rootless Docker, Firefox/Steam integration
and freshly probed filesystem UUID overrides. It can also be run separately:

```sh
# In the /workspace Linux build environment, checks both desktop and app cases:
respin-tools check-selections
# Standalone application-only driver:
python3 scripts/check_application_matrix.py
```

The pinned Linux `calamares-vm-fixture` must first exist under
`.work/native-fixture/<revision>/bin`. Each configuration evaluates in its own
Nix process to bound memory usage.

The standard `scripts/qemu_storage_matrix.rs` release matrix now includes
all-applications, no-applications and Rustup-only selections within its ten
filesystem/controller cases. The full ISO runner also accepts
`--applications all`, `none`, or comma-separated catalog IDs. Additional application selections use an 80 GiB disposable disk;
Firefox-only and empty selections retain the 40 GiB disk. After booting without
the ISO, the fixture compares the installed manifest and verifies package paths.

`tests/applications-runtime.sh` is run as the disposable VM's regular test user
after an all-applications installation. It compiles and runs C/C++ programs with
Make and CMake/Ninja, commits and clones a Git LFS file, downloads Rust stable
using Rustup, builds Rust linked to a
C library, runs a rootless Compose workload, and checks the terminal assistants'
startup. It requires network access for the Rust toolchain and container image.
Desktop launch and visual checks are recorded separately from authenticated
service use, which requires the user's accounts.

See [filesystem reliability](storage-reliability.md) for the original NVMe
failure and the used-disk, 4Kn and legacy BIOS regression cases. Emulator passes
do not establish the behavior of the physical ThinkPad's controller or firmware.

## Validation and hardware handoff

The packaged installer passed 41 library tests, one GUI model test and six
compile-fail doctests. The separately invoked storage VM passed all 18 real
ext4/Btrfs/XFS replacement and remount cases (512-byte and 4096-byte sectors),
plus FAT32 checks. All 34 generated application configurations and all 47
desktop configurations evaluated successfully. The native orchestration tools
passed 15 tests and Clippy with warnings denied. Both configuration matrices
also passed through the normal native build driver.

The new packaged GTK menu was visually exercised in a disposable live session:
search, the default Firefox selection, Rustup dependency selection and locking,
releasing that dependency, and clearing/disabling proprietary choices on opt-out.
The session imported the exact new installer package into the earlier live ISO;
this isolates UI checks from the still-pending new image validation.
[Menu result](test-results/application-menu.json),
[menu](images/applications-menu.png),
[Rustup dependency](images/applications-rustup-dependency.png),
[proprietary opt-out](images/applications-proprietary-disabled.png),
[Docker option](images/applications-docker.png). The corrected application ISO also rendered the
[application menu](images/applications-final-iso-menu.png) during its own
full installation tests: [exact-image result](test-results/application-final-menu.json).

All selected application packages built successfully, including their upstream
install checks. The complete Nix flake checks passed. The corrected application ISO is
9,560,510,464 bytes with SHA-256
`e7ec2362952305081c6e5ed6332962a13a50159f1f10352806607b93bbc45c37`.
An independent hash of the copied image matched the build output.
[Build record](test-results/application-build.json),
[checksum](test-results/application-iso.sha256). The previous application
candidate also passed a separate [BIOS live-boot smoke test](test-results/application-bios-live.json),
checking Linux, desktop/installer processes and Determinate Nix startup. This
process check does not claim rendered GUI readiness or an installed-system boot.

At the user's request, the ten final-image installation tests were stopped to
prepare the SanDisk for immediate physical-hardware testing. All ten had reached
the NixOS build/install phase, past filesystem preparation, formatting and
mounting; none had completed an installed-system boot. These are incomplete
tests, not passes. Installed application runtime and desktop startup tests have
not run. Logs and disposable disks are retained in the local artifacts.
[Handoff record](test-results/application-hardware-handoff.json).

The requested performance target is less than 60 seconds from pressing Install
after providing all inputs to installation completion on physical hardware.
This image has not demonstrated that target. Cross-architecture QEMU timing on
the ARM Mac is not a physical-hardware benchmark. The all-applications guest was
actively copying/building the target system when interrupted, with about 9.9 GiB
used after 60 minutes in the NixOS build phase. Full-system evaluation and copying
still happen after pressing Install; package caching alone does not establish
the requested completion time.

The SanDisk write completed: every one of the 9,560,510,464 image bytes matched
the source and checksum, the stale backup partition-table area was cleared and
checked, and the drive was ejected. Writing took 311.1 seconds and full read-back
87.2 seconds; these are Mac USB-transfer timings, not NixOS installation timings.
[USB report](test-results/sandisk-readback.json),
[write log](test-results/sandisk-hardware-flash.log).
Physical boot, installation completion and elapsed time remain for the user's
hardware test. The earlier filesystem-only image was archived and was never
written to this SanDisk. See the [agent handoff](agent-handoff.md) for resumption.

## Cold-module preflight regression

The first application-enabled candidate was rejected by a full-ISO NVMe/XFS
case before disk erasure: cold `modprobe xfs` exceeded a 15-second deadline
while the emulated live desktop was starting. The filesystem-only image's
passes did not expose that timing condition.
[Failure record](test-results/application-preflight-rejection.json).

The installer now allows 120 seconds for root/EFI filesystem module loading,
reports filesystem preparation in its progress text, and preserves the
underlying error with an explicit statement that no disk writes occurred.
A regression test checks both root and EFI module failures. The corrected ISO
has been rebuilt; its full installation matrix was interrupted for the requested
hardware handoff described above. The original
[rejected build record](test-results/application-rejected-build.json) is retained.

The full-install harness also allows both of the installer's separate
two-hour preparation and installation deadlines, plus test overhead. Its former
125-minute overall limit could otherwise interrupt a valid slow installation.
This changes test supervision only; installer deadlines remain unchanged.
The original all-applications run subsequently reached that old outer deadline
while the backend was still installing and is retained as an
[interrupted test](test-results/application-harness-timeout.json), never a pass.
The corrected image's unfinished tests are recorded separately in the hardware
handoff record.

## Profiler validation (2026-10-16)

Component checks: Superluminal 1.0.7705.679-alpha and Tracy 0.14.1 built with
the applications' Nixpkgs, Superluminal's install check resolving every
library of its 37 binaries and Tracy's own client, pkg-config and capture
round-trip tests passing. Genkan's, `rust/`'s and Yukimi's Cargo tests, the
`applications`, `template-lock` and `binary-cache` checks, and
`tests/check_installed_template.py` (Plasma, Tatami and GNOME/Xfce) passed, and
`nix flake check --no-build` evaluated all 70 checks.
The free systems `push-cache` publishes select Tracy and not Superluminal.

Image build and VM installation: an ISO built from the working tree of this
change, equal to its commit but for `nix fmt` whitespace, carried both
applications' closure lists. `respin-tools qemu-test --install` with
`--applications superluminal,tracy` and Tatami installed onto a disposable
80 GiB NVMe disk in 47.4 seconds from Install, downloading nothing. The
installed system booted without the ISO. The harness recorded a failure: its
fixture expects `sshd -T` to print `passwordauthentication no`, and this
OpenSSH prints `PasswordAuthentication no`; the GitHub step was otherwise
right (authorized key, `sshd` active, Git identity). On the same disk, the
fixture's other checks passed with that step skipped, and
`/etc/installer-applications.json` listed both packages at the tested store
paths, with their inputs locked beneath `sekka` in `/etc/nixos/flake.lock`.

Runtime, in that installed system's Tatami session: Tracy started from its
launcher command on Wayland and captured a live trace from a program built
against the same Tracy client (the virtual CPU needed
`TRACY_NO_INVARIANT_CHECK=1`). Superluminal started under XWayland and opened
its first-run wizard; activation was not attempted, so no capture ran.
`superluminalcmd` ran, and the setuid `pkexec` and Tatami's polkit agent were
present. Not tested: Superluminal's capture service, other desktops' sessions,
and physical hardware.

With Superluminal back on the media (2026-10-19), the full ISO built from
`8024467` (SHA-256 `5288dd32…5ea40f4`) carries Superluminal
1.0.7705.679-alpha in its store image. `respin-tools qemu-test --install
--applications superluminal,tracy` with UEFI, NVMe and ext4 on a disposable
disk passed: preparing the installation downloaded nothing (both profilers
came from the media), and the installed system booted without the ISO with
both applications recorded. Neither profiler was started in that run.
