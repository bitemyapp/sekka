# Blog post ideas

Ideas for posts on the sekka.computer blog. To write and preview one, see
[DEVELOPERS.md, "Writing a blog post"](../DEVELOPERS.md#writing-a-blog-post).

Each idea has a working title, what a reader should come away with, what
to show, and where the material is in this repository. Figures are quoted
from the linked docs and commits as they stood on 30 November 2026.
**Check first** marks a figure or status that may have moved since it was
written down: confirm it against the current tree and the live sites
before publishing.

- [What's different](#whats-different): what Sekka and Aizome are, for
  someone who has never seen either.
- [Worth your time](#worth-your-time): why a particular reader would
  install Sekka, and what they'd give up.
- [How Aizome works](#how-aizome-works),
  [Performance, measured](#performance-measured),
  [Installing and updating](#installing-and-updating) and
  [Tuning](#tuning): technical posts for Linux, Rust and Nix readers.
- [Bug stories](#bug-stories) and [Upstream](#upstream): hard problems,
  how they were found, and what went back to other projects.
- [The project](#the-project): how Sekka came to be and how it's built.

At the end are [short tips](#short-tips), [recurring
posts](#recurring-posts) and [a suggested first eight](#where-to-start).

## What's different

### Sekka in one page: NixOS you can look after without a text editor

The post the others link back to. Sekka is NixOS with a desktop of its
own: Genkan installs it, Yukimi updates it and shows what's installed and
why, and Aizome is the desktop it's made for, with Tatami, Plasma, GNOME,
Hyprland and Xfce beside it. The reader should come away knowing who it's
for and what it asks of them: a whole disk, an internet connection, an
x86_64 PC with Secure Boot off.

- Show: the Aizome desktop, Genkan, Yukimi's History page.
- End with the README's "Before you install", as plainly as it puts it.
- Material: [README.md](../README.md), the home page in
  [site/src/pages.rs](../site/src/pages.rs).

### Haiku's tabs, NeXT's menus, IRIX's Toolchest

Aizome takes its ideas from three desktops most people never used. Take
each borrowed idea in turn and say what it solves on a desktop today:
tabs as wide as their titles that stack any two apps' windows into a
group, one menu bar plus the whole menu at the pointer (❖ right-click)
and menus that tear off into palettes, the Toolchest and Desks, and the
Deskbar with each app's notifications filed under it.

- Show: the tab group screenshot, the menu at the pointer, a torn-off
  palette.
- A good closing section: what Aizome deliberately didn't take from them.
- Material: [desktop/aizome/README.md](../desktop/aizome/README.md),
  [desktop/aizome/docs/shell.md](../desktop/aizome/docs/shell.md), the
  aizome-design repository.

### Super is the command key

The most opinionated choice in Aizome, and an easy one to argue about.
❖C, ❖V and ❖Z belong to apps in every app, as ⌘ does on a Mac, so Ctrl+C
in a terminal is always an interrupt. The other half is where Super sits:
Genkan asks you to press the key just left of your space bar and, if it's
Alt, recommends swapping left Alt and Super, keeping AltGr for accents.
Each keyboard plugged in later can keep its own arrangement, so a Mac
keyboard and a PC keyboard both put ❖ under your thumb. Apps that don't
know about ❖ get it as Ctrl.

- Show: Genkan's keyboard step, Settei's per-keyboard setup.
- Be plain about the limit: under an input method (IBus or Fcitx 5),
  every keyboard types with the keys of the one in use when it began.
- Material: [README.md](../README.md) ("Genkan: welcome home"),
  [DEVELOPERS.md, "The keyboard step"](../DEVELOPERS.md#the-keyboard-step),
  the Keys page in [aizome-site/src/pages.rs](../aizome-site/src/pages.rs),
  commits `523f0a42` (#151) and `2c807b2f` (#412).

### A command palette that teaches you the shortcut

Aizome's apps publish their menus to the shell, so ❖Space searches every
command of the focused app and shows its shortcut beside it, and you need
the palette less over time. The same palette finds windows, files, apps
and settings, and does arithmetic.

- Show: the palette screenshot. A short screen recording would help here
  more than anywhere else.
- Material: [desktop/aizome/docs/shell.md](../desktop/aizome/docs/shell.md),
  [desktop/aizome/docs/kit.md](../desktop/aizome/docs/kit.md) ("Menus").

### Chanoma: the family television

The post with the widest audience. A Sekka computer under the television
that kids run with nothing but a Bluetooth controller: streaming services
full screen, films from your own folders, retro games that keep their
place, and a grown-up's PIN that decides what they see, for how long, and
when it's bedtime. The login screen takes the controller too, so the
whole evening needs no keyboard.

- Show: Chanoma's home screen from across the room, the PIN pad, the
  goodnight screen.
- Say what hasn't been checked: Netflix-style services, Dreamcast and
  PlayStation 2 games on a real television, and no GameCube or later.
- Material: [README.md](../README.md) (Chanoma),
  [desktop/aizome/docs/chanoma.md](../desktop/aizome/docs/chanoma.md), the
  two outside reviews in
  [desktop/aizome/docs/chanoma-user-review.md](../desktop/aizome/docs/chanoma-user-review.md),
  commit `3a2e1918` (#232).

### One file chooser for every app

Browsers, Electron apps, Zed and Flatpaks open and save files in Aizome's
own chooser, through the desktop portal: Files in miniature over the
app's window, with the app's filters and options. A short post with a
before-and-after, and an honest list of who still shows their own dialog
(Qt apps, GTK 4 apps that don't ask the portal).

- Material: "The file chooser (portal)" in
  [desktop/aizome/docs/apps.md](../desktop/aizome/docs/apps.md),
  `desktop/aizome/crates/aizome-portal`.

### Why every app has a Japanese name

Sekka 雪花, Aizome 藍染, Genkan 玄関, Hotaru 蛍, Shiori 栞: each name says
what the thing is for, and each app carries a plain English name that the
Toolchest, palette and Deskbar show and search by. A light post that
doubles as a glossary readers can come back to.

- Material: the apps page in
  [aizome-site/src/pages.rs](../aizome-site/src/pages.rs),
  [desktop/aizome/docs/apps.md](../desktop/aizome/docs/apps.md).

### Night, Day and High Contrast: a look that can't drift

Night is Tokyo Night with its indigos named after old dyes, Day is a nod
to IRIX, and High Contrast is for low vision. aizome.computer reads every
colour and size from Aizome's own theme crate when it's built, and
sekka.computer reads the brand's tokens file, so neither site can drift
from what it shows.

- Material: `desktop/aizome/crates/aizome-theme`,
  [docs/brand/README.md](brand/README.md),
  [site/src/tokens.rs](../site/src/tokens.rs), the brand page in
  [site/src/pages.rs](../site/src/pages.rs).

### Tatami or Aizome?

For someone choosing at install time. Tatami is Hyprland, tiled and driven
from the keyboard, adapted from Omarchy to NixOS; Aizome is floating
windows, tabs and menus. Both can be installed and chosen at login, and
some things follow you between them: a display set up in Aizome comes up
the same in Tatami.

- Material: "Tatami or Aizome?" and "What it leaves out of Omarchy" in
  [site/src/pages.rs](../site/src/pages.rs),
  [desktop/tatami/README.md](../desktop/tatami/README.md).

## Worth your time

### For people who bounced off NixOS

NixOS's promise (an update that can't leave you halfway, a way back to
yesterday's system) without editing Nix for everyday changes. Yukimi
installs software, updates, returns to an earlier generation and frees
space. Show what a generation is and what it isn't: it returns you to an
earlier system, not to earlier documents.

- Show: Yukimi's History, with the space deleting each generation would
  give back.
- Material: [README.md](../README.md) ("Yukimi", "Updating an existing
  installation").

### An update you don't have to babysit

What happens when you press Update: Sekka's newest nightly, with NixOS
and the apps at the versions that nightly built and tested, downloaded
rather than compiled (NVIDIA's driver is the exception). Yukimi stops
before the disk fills, never restarts or signs you out by itself, and can
be closed once the update is prepared: the computer starts the new system
next time. Early updates follow `main` for people who want changes sooner.

- Material: [README.md](../README.md), [DEVELOPERS.md, "Sources and
  installed-system updates"](../DEVELOPERS.md#sources-and-installed-system-updates).
- Pairs with the technical posts under
  [Installing and updating](#installing-and-updating).

### For NixOS users: take the parts you want

Aizome, Tatami and Yukimi work on any NixOS system with flakes, through
Sekka's modules. A short, practical post: the flake snippet, what each
module turns on, the binary cache that saves you compiling them, and
what you get only on a full Sekka install.

- Material: "Using it" in
  [desktop/aizome/README.md](../desktop/aizome/README.md), and the "On
  any NixOS system" sections of the Aizome and Tatami pages in
  [site/src/pages.rs](../site/src/pages.rs).

### Coming from a Mac

The command key under your thumb, one menu bar, a palette for every
command, and laptops that behave like a Mac's with a display attached:
close the lid and the built-in panel turns off and its Desk moves to the
other screen. Written for someone weighing Linux on a laptop.

- Material: [README.md](../README.md) (Aizome, and Tatami's laptop
  displays section), "Displays" in
  [desktop/aizome/docs/compositor.md](../desktop/aizome/docs/compositor.md),
  [desktop/aizome/docs/keep-awake.md](../desktop/aizome/docs/keep-awake.md).
- **Check first:** which of the docking behaviours the README describes
  for Tatami (staying awake docked on battery, for one) hold in Aizome too.

### Coming from Omarchy

Tatami adapts Omarchy's ideas to NixOS, and Aizome's terminals open in
fish set up as Omarchy sets it up. Say what carries over, what doesn't
(shortcuts that call tmux or ImageMagick, `iso2sd`, `try`), and what you
get in return: generations, Yukimi, a choice of desktops.

- Material: "What it leaves out of Omarchy" in
  [site/src/pages.rs](../site/src/pages.rs),
  [DEVELOPERS.md, "Omarchy's fish configuration"](../DEVELOPERS.md#omarchys-fish-configuration).

### A desktop for small virtual machines

In a VM with 2 CPUs, 4 GiB of RAM and no 3D, the whole Aizome desktop
took +221 MiB over the base system, against +567 for GNOME and +875 for
Plasma as Sekka sets them up, and Aizome's apps put a window up in about
19 ms. For cloud desktops, test VMs and older machines.

- Say what's in the gap (Akonadi and Baloo in Plasma, GNOME's calendar
  and search services) and what's left without them, as the performance
  page does.
- Material: the "whole desktop" section of
  [aizome-site/src/performance.rs](../aizome-site/src/performance.rs),
  [docs/performance/desktops.md](performance/desktops.md).

### Developing with AI coding agents on Sekka

Sekka treats coding agents as a workload of their own. The harnesses
(`codex`, `claude`, `gemini`, `omp` and others) run at nice −4 so they
stay responsive, while a user service moves the builds and tests they
start into their own scopes under a low-weight slice. Programs that
editors download for themselves (Zed's language servers and agents, VS
Code extensions) start without extra setup, the catalog's AI apps
download from a cache instead of compiling, and Koe dictates into any app
with Whisper running on your own computer.

- Material: [docs/tuning.md](tuning.md),
  [DEVELOPERS.md, "Programs built for other distributions"](../DEVELOPERS.md#programs-built-for-other-distributions),
  [desktop/aizome/docs/koe.md](../desktop/aizome/docs/koe.md).

### What Sekka doesn't do yet

A post that earns trust by listing the limits in one place: whole-disk
installs only, no dual boot, Secure Boot off, no ARM image, Googlebook
images withdrawn, input methods and per-keyboard keys, the terminal modes
Hotaru doesn't implement, the apps that still show their own file
dialogs. Link each to where it's tracked.

- Material: [README.md](../README.md), "What the design costs" in
  [aizome-site/src/performance.rs](../aizome-site/src/performance.rs).
- Date it clearly: it will go stale fastest.

## How Aizome works

### Hot-reloading a Wayland compositor's window manager

The strongest post for Rust readers. Aizome's compositor is two Rust
dylibs: a core that owns every client connection, and a logic library
(window management, tab groups, Desks, bindings, each frame's scene) that
is swapped between two frames without disconnecting a client. A reload
takes 2 to 16 ms.

- What makes a Rust dylib load into a separately built host: the same
  sources, toolchain, packages built together, target and profile, and no
  `RUSTC_WORKSPACE_WRAPPER` (cargo-auditable is one). A Nix build and a
  checkout built in another directory exported the same 25,113 symbols.
- The ABI fingerprint from `build.rs`, `RTLD_NOW` so nothing half-loads,
  state carried over as JSON with `#[serde(default)]` on every field, and
  libraries never closed.
- What a panic does: `catch_unwind` around every call, rollback to the
  previous logic, and the recovery path after three panics in a minute.
- The rules logic code follows, and why: a rebuilt type keeps its
  `TypeId` but may change its layout; a closure left on the event loop
  keeps calling the old build.
- Material: [desktop/aizome/docs/reload.md](../desktop/aizome/docs/reload.md).

### Restarting a desktop shell without a flicker

A companion to the reload post. A new shell starts beside the old one,
and each layer surface it draws replaces the old shell's surface of the
same namespace on the same output in the same frame. Notifications hand
over with the bus name, kit apps reconnect and publish their menus again,
and the desktop changes hands only once the new shell has read the
wallpaper.

- Material: "The shell" in
  [desktop/aizome/docs/reload.md](../desktop/aizome/docs/reload.md).

### Fast because it does less: apps that draw on the CPU

Aizome's apps rasterize with tiny-skia on the CPU into shared memory,
redraw only what changed, and never start OpenGL or Vulkan; the compositor
composites on the GPU and falls back to pixman. Every part of the desktop
has a 4 ms budget from event to frame, and an idle desktop draws one to
five frames a minute. Then the costs, in the same post: no shared
libraries (13–24 MB per app), pictures held in RAM, and uploads to the GPU
that a GL client wouldn't need (at 4K, 28.8 MB a frame in a smoke run).

- Material: [desktop/aizome/docs/rendering.md](../desktop/aizome/docs/rendering.md),
  "Rendering and the 4ms budget" in
  [desktop/aizome/docs/architecture.md](../desktop/aizome/docs/architecture.md),
  [docs/performance/why-toolkits.md](performance/why-toolkits.md),
  [docs/performance/design.md](performance/design.md).

### Typestate on a terminal's hottest path

Turning Hotaru's parser states into typestate first made printing a
character 2.16 times slower: each state owned a 32-byte `Screen` that
moved about four times per printed cell, 136 instructions against 65. The
fix keeps a one-byte tag, has states borrow their context
(`&'s mut Screen` through a `with_typed` API) and routes `Print` first,
which brought it back to 1.00. The same evaluation tried Rust
state-machine crates and found defects in three of them.

- Material: [docs/state-machine-crates.md](state-machine-crates.md).
- **Check first:** the crate defects (statig's `before_transition`,
  smlang's equality, finny's skipped guard) weren't reported upstream.
  Report them before the post names them.

### When the desktop goes wrong: the recovery overlay

Ctrl+Alt+Del opens an overlay the compositor draws itself, from its
stable core, so it works when the shell, an app or the reloadable logic is
the problem, and over a full-screen game or the lock screen. It releases
grabs and locked pointers, lists the running apps and how they're doing,
and resets stuck input. Past that, systemd's watchdog restarts the
compositor, and SysRq is the last resort.

- Material: [desktop/aizome/docs/recovery.md](../desktop/aizome/docs/recovery.md).

### Asking which key is beside the space bar

The technical companion to "Super is the command key". The compositor
catches the next key for Genkan (`catch-key`), so a modifier on its own
counts and no app hears it. One xkb option then reaches the console, the
login screen, Hyprland, X11 sessions and Aizome. libxkbcommon falls back
to `XKB_DEFAULT_OPTIONS` when given no options, which brought the swap
back for settings that had cleared it. A keymap test makes sure German
AltGr+Q still types `@`.

- Material: [DEVELOPERS.md, "The keyboard step"](../DEVELOPERS.md#the-keyboard-step).

### One index of every drive, shared by every app

`aizome-index` keeps what's in folders and drives in one SQLite database
that all Aizome apps share. A drive one app has read is known to the
others, and a second look reads only folders whose time changed. Chanoma
finds games with it. Cold exFAT drives were the hard case.

- Material: [desktop/aizome/docs/files-index.md](../desktop/aizome/docs/files-index.md),
  [desktop/aizome/docs/files-index-cold-drives.md](../desktop/aizome/docs/files-index-cold-drives.md).

### Dictation that stays on your computer

Koe began as a Rust reimplementation of hyprwhspr's core, built around
Aizome: press ❖⌥D, speak, press it again, and the words are typed where
you were, recognized by Whisper on your own computer (on the graphics
card if there is one). Nothing is downloaded or started for anyone who
doesn't turn it on.

- Say what it lacks next to hyprwhspr: a waveform overlay, streaming
  partial transcripts, other backends.
- Material: [desktop/aizome/docs/koe.md](../desktop/aizome/docs/koe.md).

### Power readings without root

Myaku shows each app's estimated energy. Getting there meant not
trusting the first numbers: a Ryzen iGPU meter showed the processor at
109 mW under a 16-core build, adding RAPL's psys domain to the package
would have shown about 8 W instead of about 2.3, and a clock that stops
during suspend would have added spikes of hundreds of watts.

- Material: commit `501d5c3f` (#134), [README.md](../README.md)
  (Activity).

## Performance, measured

### Measuring three desktops fairly, and where Aizome loses

A methods post. The same Sekka system installed three times with only the
desktop changed, plus one with no desktop; booted in turn; a probe
measuring keystroke-to-screen at 75 Hz with and without load. The
interesting part is why: all three hand the key to the client in about
0.1 ms, and the difference is whether the window's commit makes the next
vblank. Aizome composites at once; Mutter holds a commit until a few
milliseconds before the refresh, so under load 47.7% of GNOME's presses
missed the vblank, against 2.9% for Aizome.

- Asides worth a paragraph: GDM waits for a boot VGA device, so with
  virtio-gpu-pci its login screen took 17.4 s instead of 7.5; GNOME Shell
  keeps a 4928 × 3264 wallpaper at full size.
- Then the losses: Ghostty reads output faster than Hotaru, and Hotaru
  shows a keystroke about a frame later than foot.
- Material: [aizome-site/src/performance.rs](../aizome-site/src/performance.rs),
  [docs/performance/why-desktop.md](performance/why-desktop.md),
  [docs/performance/desktops.md](performance/desktops.md).

### Why apps take 100 ms to open a window

Most of an app's startup isn't the app. GTK 4 spends 48–52 ms of its
97–123 ms asking every Vulkan driver what it supports, loading NVIDIA's
library four times and lavapipe's LLVM along the way. Every Qt app pays
about 23 ms for `QT_QPA_PLATFORMTHEME=gtk3`, which loads all of GTK 3.
Aizome's kit opens a window in about 19 ms, and 12 of those go to fonts. A post with something for every toolkit's users, including a
correction to Sekka's own earlier write-up.

- Material: [docs/performance/why-apps.md](performance/why-apps.md)
  (including "A correction to design.md").
- **Check first:** whether #263, which makes the kit's font loading
  lazy, has merged and been measured.

### Making a memory-safe PDF renderer faster than PDFium

Shiori needed a PDF engine with a permissive licence, which rules out
MuPDF and Poppler. PDFium and hayro (Rust, from Typst's PDF author) both
drew the pdf.js test corpus of 1,012 files, and PDFium won at first on
what a reader needs besides drawing. Then rounds of work on a hayro fork
(cached glyphs and images, drawing only where clips let things show,
scaled JPEG decoding, PostScript functions compiled to register
instructions) took it to 0.48 of PDFium's time over 1,179 pages, with no
crash or timeout on any file. Judged against the spec, 6 of the 50 pages
where they disagree favour hayro, and PDFium's own commit admits one of
its reference images is wrong.

- Show: the per-round table, and the pages where hayro is still slower
  (meshes, soft masks over images, nested transparency).
- Material: [desktop/aizome/docs/shiori.md](../desktop/aizome/docs/shiori.md),
  [docs/performance/pdf.md](performance/pdf.md),
  [docs/performance/pdf-verdicts.md](performance/pdf-verdicts.md).
- **Check first:** which of the five pull requests sent to hayro have
  merged (the JBIG2 one had); report the hayro bugs pdf-verdicts.md
  found (the xref chain, the 16-second dash) before the post names them.

### A media player that barely touches the battery

Utsushi decodes with VA-API and hands the decoded frame to the compositor
untouched. Playing a 4K HEVC film, that's +0.56 W over idle, against
+9.96 W for mpv with Sekka's own `mpv.conf`. The honest finding is that
most of the gap is hardware decoding, which mpv can do too when asked:
tuned mpv comes within about 0.2 W.

- Material: [docs/performance/media.md](performance/media.md),
  commit `3cf03abe` (#136).
- **Check first:** Sekka's own
  [desktop/tatami/mpv.conf](../desktop/tatami/mpv.conf) still doesn't
  turn on hardware decoding. Fix that before the post points it out.

### Ghostty's author was right

The first terminal comparison gave every terminal zero scrollback.
Mitchell Hashimoto pointed out that this turns off much of
libghostty-vt's optimization and that Hotaru slows as its history grows.
Measured again with 50 MB of history, Hotaru's ASCII throughput fell from
1,047 MiB/s to 705, and Ghostty's main branch led on every corpus. A post
about publishing comparisons and correcting them in public.

- Material: [docs/performance/terminals.md](performance/terminals.md).
- **Check first:** the whole-terminal runs haven't been repeated since
  #261 sped up Hotaru's core.

### Why a freed 33 MB stayed: malloc arenas in a long-running shell

The live shell's private memory grew from 372 MiB to 693 MiB in four
hours. Two causes turned up, both in glibc's thread arenas. glibc raises
its mmap and trim thresholds to the largest block it has unmapped, so
the big, short-lived blocks of worker threads (decoding the wallpaper,
converting tray icons, D-Bus replies) were carved from arenas that never
gave the memory back: fifteen of 26–63 MB, where the shell used about 15
MB. The shell now fixes the thresholds at start. And the palette's file index
walked a home folder on twelve threads, each arena keeping its share of
33 MB of paths below the trim threshold, where `malloc_trim` doesn't
reach; the walk now appends to one arena reserved on the calling thread.

- Material: "Memory" under the shell in
  [desktop/aizome/docs/performance.md](../desktop/aizome/docs/performance.md),
  commits `7bd479d0` (#311) and `3a17e7f5` (#330).
- **Check first:** aizome.computer's performance page and
  [docs/performance/design.md](performance/design.md) still say the cause
  wasn't found. Neither fix has been measured over a long live session
  yet; measure one after #330, then update both.

### Zooming a PDF in 4 ms instead of 382

Shiori zoomed by scaling bicubically on one thread: 382 ms at the median.
It now builds stand-in tiles from the ones it already has, on up to 16
threads, in 4.25–4.43 ms, then draws the real ones. A short post on the
kit's frame budget and what it took to meet it.

- Material: "Every exception" in
  [desktop/aizome/docs/performance.md](../desktop/aizome/docs/performance.md).

## Installing and updating

### Installing NixOS in under a minute

Genkan does the expensive work while you read the summary: it picks the
disk identities, evaluates the system once, builds it in RAM if it fits
and reads the whole closure into the page cache, all before you confirm
erasing the disk. A prebuilt system with every desktop on the ISO means
an Aizome and GNOME install expects to fetch 16 MiB, where it once
expected 1,434 MiB, mostly rustc and cargo. And a hand-written parallel
copier lost to plain `nix copy`, 48.0 s against 30.5, so it was removed.

- Material: [docs/fast-install.md](fast-install.md), commit `c925e6b3`
  (#104).
- **Check first:** fast-install.md's runs are from the release
  candidates before Genkan was rewritten on the kit; time an install from
  a current ISO.

### Updates that never compile

How Sekka keeps that promise: its own cache on Cloudflare R2, which uploads
only what cache.nixos.org doesn't serve; numtide's cache for the AI apps,
asked last at priority 55; the NixOS CUDA team's cache on NVIDIA
systems; NVIDIA's driver and other redistributable unfree packages
published, while Chrome and VS Code, whose licences forbid it, aren't;
and a coverage gate that holds back a nightly until everything it needs
is downloadable.

- Material: [DEVELOPERS.md, "Binary cache"](../DEVELOPERS.md#binary-cache),
  `scripts/check_cache_coverage.py`, commits `8ce1e2dd` (#428) and
  `0e5a1b9b` (#370).

### How a laptop came to compile Codex and fill its disk

The incident behind the previous post. Three causes stacked: numtide's
cache was set up only on the builder, a system's Nix daemon takes its
caches from the running system (so the update that adds a cache can't use
it), and updates took numtide's newest commit, which might not be cached
yet. The fixes: installed systems follow Sekka's inputs, a `nightly`
branch moves only after checks pass and the cache is pushed, Yukimi's
helper passes the new system's caches to the build that adds them, and
an update won't start with under 10 GB free.

- Material: [docs/codex-rebuilds.md](codex-rebuilds.md).

### Our updates spent 14 minutes downloading a tarball

An update took about 16 minutes, 14 of them fetching Sekka's own source
as a tarball GitHub generated at about 450 KB/s. Updates now fetch with
shallow Git, Hotaru's benchmark data moved to its own repository, the
source went from 344 MB to 241 MB compressed, and root's part of an
update took about 20 seconds with no Git fetch.

- Material: commit `b176b45b` (#348).

### Live switch or restart?

Every Tatami build changed the display manager's unit, because session
entries pointed at store paths, so NixOS held the update for the next
boot: on one machine, 2 of its last 12 updates needed a restart for that
reason alone. A post about `X-RestartIfChanged`, and when an update
really does need a restart.

- Material: commits `6e927e69` (#26) and `f537632b` (#27), "Updating an
  existing installation" in [README.md](../README.md).

### What deleting a generation really frees

Neighbouring generations share most of their store paths, so adding up
per-generation estimates misleads. Yukimi prices the set you tick: in the
VM check, the set gave back 33,505,280 bytes against an estimate of
33,492,992, while the two estimates alone would have been 9.5% short.

- Material: commit `d866289c` (#270), Yukimi in [README.md](../README.md).

### `lib.mkForce false` that lost to `true`

The systems Sekka published as refusing unfree packages set
`nixpkgs.config.allowUnfree = lib.mkForce false` beside a plain `true`.
Nixpkgs merges `nixpkgs.config` its own way, and the plain `true` won:
those systems allowed unfree packages all along. Nothing showed until
Chanoma brought Chrome and two emulator cores with Aizome. A short Nix
gotcha post.

- Material: the "installed-systems" paragraph in the body of commit
  `3a2e1918` (#232).

### Programs built for other distributions just start

On plain NixOS a downloaded binary hits a stub loader and exits 127.
Sekka turns on nix-ld, because editors download programs all the time:
Zed's rust-analyzer, CodeLLDB and agents, VS Code extensions, mise
runtimes. The details are good: Zed starts those downloads with an
environment of its own, nix-ld restores the program's environment before
its entry point so rust-analyzer's cargo doesn't inherit the library
path, and the library set stays small on purpose because
`LD_LIBRARY_PATH` beats a binary's `RUNPATH`.

- Material: [DEVELOPERS.md, "Programs built for other
  distributions"](../DEVELOPERS.md#programs-built-for-other-distributions).

### Evaluating a software catalog without building it

Instantiating every package in Yukimi's catalog to check it raised an
Aizome system's evaluation from 8.6 to 15.9 s of CPU and its peak memory
from 2.1 to 3.7 GB. Reading metadata only gets the same answers for much
less. Pairs with how CI's evaluation was cut (81–95 s before anything
built, one ISO check taking 221 s single-threaded).

- Material: commits `20d2c569` (#129) and `e97b52f7` (#365).

## Tuning

### Tuning from measurements, not folklore

CachyOS-inspired settings without a custom kernel, each kept or changed
by what it measured. `preempt=full` cut the frames another app missed
during a terminal build from 4.1% to 0.3% and p99 wakeup lateness during
a Nix build from 825 to 145 µs, while 4K read p99 rose from 2.0 to 3.2
ms. Swappiness is 60, not CachyOS's 100, because two days of real swap
read back 65% of swapped pages against 11% of evicted file cache. A 1 ms
scheduler slice made frames worse (7% missed against 4.1%), and sched-ext
schedulers wait because lavd and bpfland ignore cgroup weights.

- Material: [docs/tuning.md](tuning.md),
  [docs/responsiveness.md](responsiveness.md),
  [docs/interactive-scheduling.md](interactive-scheduling.md).
- The doc says most of these are one run each; say so.

### Scheduling a desktop for people who run builds

ananicy rules (shells at nice 0, compilers at 3, agent harnesses at −4),
Aizome launching apps into `app.slice` so a terminal's build stops
sharing the compositor's scheduling group, and the harness that measures
a live session under build load for about 15 minutes. Why ananicy's
cgroup features are off: moving processes out of their units broke VT
switching and logout. And the patches: ananicy applied scheduling only to
a process's main thread, so a Nix process's garbage-collector threads
escaped it; Proton games now get their priority back from Steam's
inherited nice +16.

- Material: [docs/tuning.md](tuning.md), commits `e2a1e508` (#275) and
  `4d4a12a4` (#448).

## Bug stories

### A bigger pointer crashed the session

Asking for a 64 pt pointer with Adwaita gave a 72 px image cropped at the
origin, which took Smithay's fast path for copying into a KMS cursor
plane. That path copied the whole buffer's rows, ran past a 64×64 plane's
mapping on i915, and every login crashed. VM tests never showed it:
virtual GPUs offer a cursor plane only to a compositor that supports
cursor hotspots, which Smithay doesn't.

- Material: [desktop/aizome/docs/cursor-plane.md](../desktop/aizome/docs/cursor-plane.md),
  [docs/upstream/smithay/README.md](upstream/smithay/README.md), commit
  `cb414e91` (#326).

### 144,187 screen-sharing sessions that never ended

After an hour-long Google Meet share on Hyprland, Tatami's compositor,
its main thread sat at 100%. It stored screencopy regions in pixels and compared them in
logical units, so at any scale but 1 every frame began a new session.
Sekka's patch caps a client at 32 sessions and ends idle ones.

- Material: commit `34e92241` (#9).
- **Check first:** whether the patch went to Hyprland, and its state.

### The nightly failed with `Invalid BuildResult status ^P`

The real error was hidden. An upstream Nix client was talking to a
Determinate daemon; when one build failed, the daemon cancelled the
builds beside it and reported them as status 16, which the upstream
client can't decode (0–14). The client crashed on the cancellation and
the original failure was lost.

- Material: [docs/incidents/2026-10-20-nightly-build-status-decode.md](incidents/2026-10-20-nightly-build-status-decode.md).

### Two Plymouth bugs behind a boot splash

Sekka's splash checks Caps Lock on every frame while you type the disk
passphrase. When the GPU driver took over from simpledrm, that check
read a keyboard Plymouth had already freed: a crash in 3 of 11 test
boots. Separately, in 4 of 8 VM boots the splash got no keys at all, Esc
included, depending on whether `/dev/fb0` or `card0` was found first.

- Material: [docs/upstream/plymouth/](upstream/plymouth/keyboard-removal.md)
  (keyboard-removal.md, console-owner.md).
- **Check first:** plymouth!519 and !520 were in review.

### Smaller stories, a paragraph each

- **Typing a password ran window commands.** With the window menu open
  as the session locked, the first letters of the password ran as the
  menu's verbs: C closed the window. Commit `71061d4f` (#150).
- **Logins refused after a killed launcher.** The session launcher cleaned
  up only after `systemctl --wait` returned; killed first, it left a
  compositor that the next login's guard took for a running session.
  [docs/incidents/2026-10-28-aizome-orphaned-session.md](incidents/2026-10-28-aizome-orphaned-session.md).
- **A fresh install that booted to emergency mode.** The installed
  configuration named a stale EFI UUID that `nixos-generate-config` took
  from the first matching alias. "Additional failure caught by the
  rebuilt ISO tests" in [docs/storage-reliability.md](storage-reliability.md).
- **Checking bytes before erasing a disk, and backing it out.** Nix never
  rehashes what's already in the store, so a corrupt file passed
  preparation and failed only after erasure. The check went in, then
  partly came out again for its cost.
  [docs/incidents/2026-10-24-installer-hash-mismatch-after-erase.md](incidents/2026-10-24-installer-hash-mismatch-after-erase.md).
- **A black lock screen after undocking.** Lock surfaces were made only
  when the lock began, so a laptop panel coming back had nowhere to type.
  [docs/incidents/2026-10-27-lock-screen-display-change.md](incidents/2026-10-27-lock-screen-display-change.md).
- **One output's picture on another.** Smithay shares one intermediate
  buffer per GPU pair, and nothing ordered a draw after the previous
  copy. Commit `bb7777ac` (#281); not yet checked on real multi-GPU
  hardware.
- **A phantom display.** An Apple Studio Display's second tile became a
  2560×2880 display of its own. Commit `60c04075` (#279).
- **Wi-Fi switches that failed 15 times in 720.** NetworkManager dropped a
  scan it had asked for; none of 288 failed with the fix. Commit
  `503d63ba` (#34).
- **OCR in VM tests.** A password field read as "demo|" because OCR
  caught the caret, and at 04:44 the panel clock read "B4:44" for 90
  seconds. Commit `e0b457a5` (#364).

## Upstream

### What Sekka sends back

A roundup of fixes found in Sekka and sent to other projects, with their
state: Smithay (a keyboard layout reset by masking with flag constants,
input-method commits dropped after IBus restarts its serial, the cursor
plane above), Plymouth (above), gnome-keyring (a race at a client's first
call), ananicy-cpp (its startup scan), Hyprland (screencopy sessions),
hayro (five pull requests). Also what's written up but not sent yet,
such as the report on NVIDIA 615.78 leaking sync objects.

- Material: [docs/upstream/README.md](upstream/README.md) and the pages
  under it, [docs/tuning.md](tuning.md), the shiori.md section on hayro.
- **Check first:** every state. Smithay's pull requests are waiting on
  descriptions you write yourself, under Smithay's AI policy; link them
  once those are up.

## The project

### Seven weeks of Sekka

The repository began on 10 October 2026 by gathering the installer, Tatami
and Yukimi into one place. Aizome became the default desktop on 20
October, its source moved in on 27 October, the live ISO ran Aizome and
Genkan left GTK for the kit the same day, the toolkit became Sukumo on 29
October, and Hotaru, Shiori, Utsushi and Nisshi arrived on 30 October.
Chanoma came on 23 November. A narrative post, with a screenshot from
each stage.

- Material: `git log --reverse` on `main`, commits `fa816646` (#1),
  `cba46bc2` (#32), `ff68bd58` (#107), `4dc88571` (#125), `ad455d75`
  (#139), the screenshots in [docs/images/](images/).

### How Sekka is tested

Component tests, NixOS VM checks and screenshot goldens, and the line
between them and qualifying an ISO: a nightly ISO is published only after
that exact image was installed and used in UEFI and BIOS virtual
machines, so the newest ISO can be older than the newest update. Include
the uncomfortable part: Aizome's 33 VM checks ran in no workflow for a
while, and four were failing on `main` unseen.

- Material: [TESTING.md](../TESTING.md), "Trying Sekka" in
  [README.md](../README.md),
  [.agents/skills/sekka-iso-qualification/SKILL.md](../.agents/skills/sekka-iso-qualification/SKILL.md),
  commit `039bd5bf` (#425).

### Auditing 999 implicit state machines with coding agents

Claude Code agents read 525,028 lines in 1,699 files, one agent per slice,
and catalogued 999 state machines hiding in booleans and options. Every
one of the 13,432 `path:line` citations was then checked mechanically, and
of the 176 suspected bugs on high-priority machines, reproductions
confirmed 160. An independent review upheld 40 of 65 findings outright, 23
with a caveat, and overturned 2. A post about what held up, what didn't,
and the checks that made the output trustworthy.

- Material: [docs/implicit-state-machines.md](implicit-state-machines.md),
  commit `e5f70c3e` (#282).
- How much to say about building Sekka with agents is your call; this
  post and the one below are where it comes up.

### GitHub's scheduler was hours late, so a crontab starts the nightly

A short one. In October and early November 2026, GitHub created every
scheduled run of the nightly 3½ to 10 hours late and dropped 7 of 22
days, while the builder picked each one up within seconds. Now a crontab
dispatches it at 4:17 AM Central.

- Material: [DEVELOPERS.md, "Nightly builds"](../DEVELOPERS.md#nightly-builds),
  commit `8e0acbe5` (#274).
- Show the token's scope, not where it's kept.

### Screenshots you can trust

The README's screenshots are captured at scale 2 in test VMs built from
Sekka's own modules, shown at their original resolution, never upscaled,
with their provenance written down. A short
post on why, and how the captures are made.

- Material: [docs/screenshots.md](screenshots.md), "Screenshots and
  attribution" in [DEVELOPERS.md](../DEVELOPERS.md#screenshots-and-attribution).

## Short tips

Posts the size of the command palette draft: one thing, how to do it, and
why it's useful.

- The whole menu at the pointer (❖ right-click), and tearing a menu off.
- Stacking two apps' windows into a tab group, and Alt-dragging the one
  showing.
- Moving the Deskbar to the left or right, or down to icons.
- The Shelf: park a drag halfway.
- Desks, and seeing them all with ❖⌃↑.
- Ctrl+Alt+Del when something is stuck.
- Freeing space by deleting old generations in Yukimi.
- Writing a USB stick with Kakehashi, which reads every byte back.
- Changing desktops or the login screen after installing, with
  `sekka-update --choose`.
- Early updates, and going back with `sekka-update --nightly`.
- Logging in automatically as someone.
- Keep Awake for long builds.
- Choosing foot over Hotaru, or bash over fish.
- Seeing the boot messages behind the splash with Esc.
- Nisshi: reading the journal with filters suggested from what wrote
  each message.

## Recurring posts

- **What landed this month.** Merged pull requests worth a user's
  attention, with a screenshot each. The squash-merge subjects on `main`
  already read like release notes.
- **Where Aizome loses.** Re-run the comparisons and report every place
  Aizome is behind. Each time something leaves the list, that's a post.
- **Upstream.** The state of every patch Sekka carries and every fix it
  sent, from [docs/upstream/](upstream/README.md).

## Where to start

A suggested order for the first eight, mixing the groups:

1. Sekka in one page
2. Super is the command key
3. Hot-reloading a Wayland compositor's window manager
4. Chanoma: the family television
5. Making a memory-safe PDF renderer faster than PDFium
6. For people who bounced off NixOS
7. Why apps take 100 ms to open a window
8. Programs built for other distributions just start
