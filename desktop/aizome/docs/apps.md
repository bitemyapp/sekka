# Aizome's apps

Every app is a crate in `apps/<name>` built with `aizome-kit`. Names are
Japanese words that say what the app is for, in keeping with Aizome and Sekka
(Tatami, Yukimi, Genkan); each carries a plain English generic name, which
the Toolchest, the palette and the Deskbar show beside it and search by.

| App | Generic name | Crate | Binary | App ID | What the name means |
|---|---|---|---|---|---|
| Settei 設定 | Settings | `apps/settei` | `aizome-settei` | `org.aizome.Settei` | settings |
| Yukimi 雪見 | Software | `apps/yukimi` | `aizome-yukimi` | `org.aizome.Yukimi` | snow-viewing, through a shōji's low pane of glass (Sekka's Nix software manager, made native) |
| Hako 箱 | Files | `apps/hako` | `aizome-hako` | `org.aizome.Hako` | box |
| Sumi 墨 | Text Editor | `apps/sumi` | `aizome-sumi` | `org.aizome.Sumi` | ink |
| Fusen 付箋 | Notes | `apps/fusen` | `aizome-fusen` | `org.aizome.Fusen` | sticky notes |
| Koyomi 暦 | Calendar | `apps/koyomi` | `aizome-koyomi` | `org.aizome.Koyomi` | almanac, calendar |
| Tokei 時計 | Clock | `apps/tokei` | `aizome-tokei` | `org.aizome.Tokei` | clock |
| Soroban 算盤 | Calculator | `apps/soroban` | `aizome-soroban` | `org.aizome.Soroban` | abacus |
| Tenki 天気 | Weather | `apps/tenki` | `aizome-tenki` | `org.aizome.Tenki` | weather |
| Tansu 箪笥 | Disks | `apps/tansu` | `aizome-tansu` | `org.aizome.Tansu` | chest of drawers (partitions as drawers) |
| Kura 蔵 | Disk Usage | `apps/kura` | `aizome-kura` | `org.aizome.Kura` | storehouse |
| Myaku 脈 | Activity | `apps/myaku` | `aizome-myaku` | `org.aizome.Myaku` | pulse |
| Nisshi 日誌 | Logs | `apps/nisshi` | `aizome-nisshi` | `org.aizome.Nisshi` | log book, a day's record (a ship keeps a 航海日誌) |
| Shashin 写真 | Images | `apps/shashin` | `aizome-shashin` | `org.aizome.Shashin` | photograph |
| Shiori 栞 | Documents | `apps/shiori` | `aizome-shiori` | `org.aizome.Shiori` | bookmark (the slip that keeps your place in a book) |
| Utsushi 映し | Media Player | `apps/utsushi` | `aizome-utsushi` | `org.aizome.Utsushi` | projecting, as onto a screen (the 映 of 映画, film) |
| Annai 案内 | Welcome | `apps/annai` | `aizome-annai` | `org.aizome.Annai` | guidance |
| Koe 声 | Dictation | `apps/koe` | `aizome-koe` | `org.aizome.Koe` | voice |
| Chanoma 茶の間 | TV | `apps/chanoma` | `aizome-chanoma` | `org.aizome.Chanoma` | the family room, where the television is (and the low table it stands on) |

Also part of the session, not separate apps: the Toolchest, the command
palette, notifications, the lock screen and the polkit dialog (all in
`aizome-shell`), and the file chooser other apps open and save with
(`aizome-portal`, below). The terminal is Hotaru (`apps/hotaru`); foot stays
installed, themed by Aizome's module, as a choice in Settei's Default Apps.

## Conventions

- **Desktop entry** `org.aizome.<Name>.desktop`: `Name=<Name>`,
  `GenericName=<generic>`, `Comment`, `Keywords` (the generic name and
  common synonyms: Settings gets "preferences;control panel;system";
  Soroban gets "calculator;math;arithmetic"), `Categories`,
  `Icon=org.aizome.<Name>`, `Exec=aizome-<name> %F` (or `%U`),
  `StartupWMClass=org.aizome.<Name>`, `DBusActivatable=false`.
- **Icon**: `icons/apps/org.aizome.<Name>.svg` (drawn by `icons/genicons.py`),
  installed to `share/icons/hicolor/scalable/apps/`.
- **App ID** on every window (`xdg_toplevel.set_app_id`): the app ID above.
  The compositor treats `org.aizome.*` windows as speaking Aizome's command
  key natively.
- **One instance**: a second launch hands its arguments to the running one
  (a Unix socket in `$XDG_RUNTIME_DIR/aizome-app.<name>.sock`) and exits.
- **State** in `$XDG_STATE_HOME/aizome/<name>/`, **data** in
  `$XDG_DATA_HOME/aizome/<name>/`, **settings** in
  `$XDG_CONFIG_HOME/aizome/<name>.toml`; desktop-wide settings come from
  `aizome-config`.
- **Menus**: the kit's standard app, Edit, Window and Help menus, extended
  by the app; every command reachable from the palette.
- **Look**: only the kit's widgets and the theme's colours; Night and Day
  must both look finished; every target 24pt or more; all of it reachable
  by keyboard.
- **Frame budget**: 4 ms for a typical interaction; measure with
  `SIDESTEP_FRAME_STATS=1` and note exceptions in `docs/performance.md`.
- **Headless test**: each app has at least one test that runs it with
  `SIDESTEP_BACKEND=null`, drives it through messages and checks its state,
  and golden images of its main views through the offscreen renderer.

## What each app does

Sources to port from are in the Sekka repository (`~/work/sekka`, or
`git -C ~/work/sekka show origin/main:<path>` for what's only on main):
Tatami's GTK apps are under `desktop/tatami/`. Yukimi already shares its native
interface across desktops; its backend libraries remain under `apps/yukimi/`.
They are MIT OR Apache-2.0 by the same author: copy what helps and rewrite
the UI with the kit. Keep their behaviour and their care for edge cases.

### Settei (Settings)

The macOS System Settings model in Aizome's look: a sidebar (search field
on top, then the user's card, then panes in groups with Lucide glyphs on
small `focus`/dye-coloured tiles) and the pane on the right as forms.
`aizome-settei --pane <id>` opens a pane; `--list-settings --json`
prints every pane and searchable option (id, title, path, keywords) for the
palette. Search filters the sidebar and highlights options.

- **Network**: Wi-Fi (on/off, networks, join with password or hidden, known
  networks, forget, auto-join), wired, VPN and WireGuard (list, connect,
  import, remove), per-connection details (IPv4/IPv6 method, addresses,
  DNS, proxy read-out, metered, MAC), airplane mode, hotspot if supported.
  Port `desktop/tatami/network` (window.rs, details.rs, join.rs) onto
  `aizome-sys::network`.
- **Bluetooth**: on/off, discoverable name, nearby and paired devices,
  pairing with passkey confirmation, connect, disconnect, forget, battery.
- **Sound**: output and input devices with volume, balance and mute, level
  meter for input, per-app volumes, alert sound and volume.
- **Notifications**: Do Not Disturb with schedule, per-app allow/banners/
  sounds, show previews when locked.
- **Displays**: arrangement by dragging output rectangles, resolution and
  refresh, integer scale (1×, 2×, 3×) with fractional opt-in, rotation,
  enable/disable, mirror, primary; changes apply live through the
  compositor IPC (`output-config`) with a 15-second "Keep these settings?"
  revert. Night Light if the compositor supports it. Port the arrangement
  logic and care of `desktop/tatami/displays` (arrangement.rs, model.rs),
  replacing Hyprland calls with Aizome's IPC.
- **Appearance**: Night, Day, Auto (by sunset), High Contrast, with
  previews; focus colour (amber, cyan, rose, lime); effects tier (Full,
  Lean, Austere) with a description of each; Size (small, medium, large);
  wallpaper for Night and Day (a grid of `/run/current-system/sw/share/backgrounds`
  and `~/Pictures`); reduced motion. Wallpaper choices distinguish System
  default (the session's picture) from No picture (a plain background).
  Each theme remembers its own choice, including after logout.
- **Desktop & Deskbar**: Desks (names, folders, add/remove), Deskbar
  (collapsed, pinned apps, show the Shelf), desktop icons (show disks,
  Home, Trash), windows (stack new windows of the same app, double-click on a
  tab: fill or minimise, command key for all apps).
- **Menu Bar**: clock (24h, seconds, date), which systray widgets and meters
  show.
- **Search**: palette scopes on and off, file index folders and
  exclusions, rebuild the index, forget the palette's history.
- **Performance** (Display & Performance): the renderer (GPU or software,
  with which one is running), effects tier, frame statistics from
  `aizomectl stats` and the apps (p50/p95 against the 4 ms budget, live),
  the refresh rate.
- **Battery & Power**: power mode, battery health and a charge history,
  turn the display off after, lock after, what the power key does, sleep
  when the lid closes (shows the system configuration's value if NixOS
  manages it).
- **Lock Screen**: lock after idle, require the password after sleep or
  screen off, show the clock.
- **Users & Groups**: the current user's name, picture, password; other
  accounts (AccountsService), admin or standard, add and remove, automatic
  login. On Sekka automatic login is the system's `calamares.autoLogin`,
  which every login screen it offers reads: Settei proposes it in Yukimi
  (`aizome-yukimi --choose calamares.autoLogin=NAME`, or empty for no one),
  and it applies from the next start. It leaves out people who still have
  a password to set at their first login (Yukimi's helper refuses them,
  and a locked or expired account), and
  removing the person it names waits until it has been turned off, which
  the remove sheet proposes in Yukimi (the choice is read again when Remove
  is pressed, so one made in Yukimi meanwhile counts). Elsewhere on NixOS,
  and under greetd anywhere, only the
  configuration sets it, so the row shows it without changing it (greetd's
  `[initial_session]` from the active service's configuration, including
  NixOS's store path). Only other systems use AccountsService's flag
  (GDM's). Where Chanoma is installed, the pane also has the TV account
  (set up, how it signs in: nothing, a PIN or a password; forget its Chanoma's
  PIN; remove), through `aizome-tv-account` as root (`docs/chanoma.md`, "The TV
  account"). Its shell is nologin, so it isn't among those offered for
  automatic login.
- **Keyboard**: layouts (searchable list from `aizome-sys`'s xkb data, with
  variants), switching shortcut, key repeat delay and rate, modifier keys
  (swap Alt/Super, Control/Super or Control/Alt on both sides or just one),
  Caps Lock as (Caps Lock, Control, Escape, Compose), compose key, and the
  list of Aizome's shortcuts (from the compositor's `keys` config, editable).
  In Typing → Keys → Modifier keys, choose **Swap left Alt and Super** for a
  Mac-style position while keeping Right Alt (AltGr) for accents and symbols.
  Changes apply immediately and persist across logins; **Default**
  restores the modifier arrangement. Until changed here, layouts and
  options are the system's (`services.xserver.xkb`, which Genkan writes). Open this control directly with
  `aizome-settei --pane keyboard.modifiers`.
  The modifier keys, Caps Lock and Compose key can differ from keyboard to
  keyboard: Keys → Keyboard chooses whose they are, every keyboard's
  without its own (`[input.keyboard]`) or one keyboard's
  (`[[input.keyboards]]`, by the name and vendor:product it gives), and −
  forgets a keyboard's own. **Set Up…** (`aizome-settei --pane
  keyboard.setup`) asks for the key just left of the space bar on the
  keyboard to set up. The compositor catches that key (`catch-key`: an
  app never hears a modifier key alone) with the keyboard it came from,
  so the press says which keyboard and where its ❖ should go: Alt there,
  as on a PC, suggests **Swap left Alt and Super**; ⌘ Command or the Windows
  key, nothing; Control, **Swap Control and Super**. The space bar or a
  key right of it asks again. Its Caps Lock and Compose key start as
  other keyboards' or, when there's one, as another keyboard's own.
  **Same as Other Keyboards** keeps it typing as the others do;
  while no key has come, it applies to the keyboard
  chosen from those plugged in or paired and not set up, for one with no
  space bar to press beside (a security key, a mouse's receiver). Layouts,
  repeat, Num Lock and shortcuts are every keyboard's. Setup is optional:
  new keyboards inherit the shared settings without notifications.
  A saved profile also covers other interface names with the same
  vendor/product ID when only one profile has that ID; exact name matches
  keep priority. `--keyboard "Name (vendor:product)"` opens the setup sheet
  with that keyboard chosen.
- **Mouse** and **Trackpad**: pointer speed and acceleration, natural
  scrolling, tap to click, two-finger or corner right-click, disable while
  typing, scroll speed. Trackpad can also turn every touchpad off; its
  other settings are greyed out and kept until it's on again.
- **Printers & Scanners**: printers with status, add (discovered or by
  address), remove, default, test page, queue.
- **General**: About (the mark, Sekka version, hardware summary, hostname
  rename), Software Update (opens Yukimi's Updates), Storage (a bar of what
  fills the disk, opening Kura), Startup (Sekka's boot splash, on or off
  from the next start; the button proposes the change in Yukimi with
  `--choose calamares.bootSplash.enable=…`, and "Not offered" where the
  system doesn't declare it), Date & Time (automatic, timezone map or
  search, 24h), Language & Region (locale, formats preview), Default Apps
  (browser, mail, terminal, text editor, files, images, PDF, music, video),
  Login Items (autostart entries on and off).
- **Accessibility**: reduced motion, High Contrast, larger text (Size),
  cursor size, sticky and slow keys (xkb options), visual alert flash.

As built, beyond the above:

- Changes reach the system as soon as they're made; a name typed in a
  field (a Desk's, the computer's, yours, the Bluetooth name) is kept when
  the field loses the focus as well as on Return. The host name still
  waits for Return, since it asks first.
- **Displays** shows Night Light where the compositor says a display takes
  a gamma table (the switch is `[night_light] enabled`, applied at once),
  with today's sunset and sunrise where the computer is; where none does,
  it says why there's no switch.
- **Sound**: the alert sound and volume are the shell's: it plays the
  alert for the system bell (xdg-system-bell, through the compositor),
  notifications' sounds at the alert volume, and, with "Play feedback
  when volume is changed", the theme's `audio-volume-change` at the new
  volume after the volume keys or the Sound panel's slider; all from the
  freedesktop sound theme with `pw-play`. Flash the screen for alerts
  flashes its edge as well as sounding.
- **Appearance**: Auto following sunset and sunrise turns at them where
  the computer is, and says when and where ("Day from sunrise (08:15) to
  sunset (18:57) in Paris"). Where it is: what GeoClue tells the shell
  (asked as `org.aizome.Shell` while something follows the sun, kept in
  `[location]` to 0.01°), else the time zone's city from tzdata; the
  compositor's Night Light, the shell, the apps and Settings reckon it the
  same way (`aizome_config::location`).
- **Date & Time** shows automatic time as set by the system configuration
  where NixOS keeps systemd's units in the store (timedated can't switch
  it there): change `services.timesyncd.enable`.
- **Default Apps**: the terminal chosen is what ❖Return starts: the
  compositor reads the same `xdg-terminals.list`, so the two can't
  disagree. The first session of an Aizome with Hotaru moves foot, the
  default before it, to Hotaru; a terminal chosen before stays
  (`AppIndex::move_terminal_to_hotaru`).
- **Printers & Scanners**: Add Printer leaves out printers already set
  up, cups-browsed's queues among them.
- **Trackpad** says when no trackpad is connected; its settings are kept
  for one.
- **Users & Groups** reads a picture again when AccountsService replaces
  it at the same path. With `users.mutableUsers = false` the account
  types show but can't change; Remove names the account's own home
  folder.
- **Network**: search finds every option whatever the pane shows (with
  no VPNs, "Add VPN"; with Wi-Fi off, the network lists' options show the
  Wi-Fi switch). A password sheet keeps what's typed while another join
  goes, and a join that fails opens its sheet again as it was, with why.
  A saved network's new password or enterprise account is tried in
  memory and kept only once it joins, so a refused one costs nothing.
  The hotspot says the network's name others see. Airplane mode where
  `/dev/rfkill` can't be written switches NetworkManager's radios and
  BlueZ's adapters off, and those back on after.
- **Bluetooth**: a pairing sheet closes when BlueZ cancels it, when our
  pairing ends (a code only shown included), and a device that asked to
  pair (Authorize) leaves no spinner once answered.
- **Displays** previews mirroring live under "Keep these display
  settings?" as it does the other risky changes, and follows `[[outputs]]`
  changed elsewhere while it's open (panes hear when `settings.toml`
  changes on disk).
- **Language & Region**: the formats preview follows the locale localed
  has, whenever it changes.
- **Search**: Forget removes the palette's history for good: the shell
  records picks into the file and reads it again when it changed.
- GTK and libadwaita apps follow the theme and the focus colour through
  dconf (`color-scheme`, `gtk-theme`, `accent-color`, high contrast),
  which the shell writes.
- The NixOS module lets a local, active administrator (wheel) change the
  time zone, the computer's name, the language and keyboard, and
  networks without a password prompt, as GNOME does.
- `nix build .#aizome-checks.settings` boots a VM and changes
  something in every pane by clicking and typing through the compositor
  (`nix/vm-settings-test.nix`, `nix/vm-settings-test.py`), then checks
  the system took it and that Settings shows it when opened again.

### Yukimi (Software)

Yukimi is Sekka's Nix software manager on every desktop: Overview,
Installed, Discover, Updates, History, Storage and Desktops
(read Sekka's `apps/yukimi/README.md`), built with the kit.
It shares the canonical UI-independent crates (`yukimi-config`,
`yukimi-store`, `yukimi-system`) under Sekka's `apps/yukimi/crates/`
with the helper and CLI, and uses Sekka's installed privileged
helper (`yukimi-helper`, with its polkit policy) for system changes, found
where Sekka's Yukimi package installs it.

As built: the helper is the program Sekka's polkit action
`io.github.bitemyapp.Yukimi.change-system` names (its
`org.freedesktop.policykit.exec.path`, read from the installed policy), run
through `/run/wrappers/bin/pkexec --disable-internal-agent`, so it needs
`programs.yukimi.enable` (Sekka sets
it on every desktop) and nothing
of Aizome's session. Its cache is `~/.cache/aizome/yukimi`, reading the former GTK
interface's package index and last check from `~/.cache/yukimi` until it has
its own. `aizome-yukimi --sample` shows a sample system;
`AIZOME_YUKIMI_ETC=/some/etc` looks at another system's configuration
without changing anything.

Yukimi waits up to five seconds through an unavailable authentication
agent by retrying only recognized pre-execution pkexec failures (complete
C-locale diagnostics, matching exit status, and no helper stdout). It never
retries a build or activation failure. An unavailable dialog offers **Try
Again**; denial and cancellation are distinct. Generic failures preserve
the helper's report without inventing a successful rollback.

`nix build .#aizome-checks.polkit-recovery` exercises real Yukimi,
polkit and PAM through two prebuilt system activations that change the
package profile, then shell replacement, an interrupted password dialog,
and retrying after a sustained agent outage. The fixture substitutes
prebuilt profiles for Nix evaluation/building.

It also changes what used to take typing `sudo` commands:

- **Early updates** (Updates): a switch to update Sekka from its `main`
  branch as soon as changes are merged, before the nightly checks
  (`change --sekka --follow sekka=main`; off goes back to `nightly`).
  Sekka keeps that choice through later updates. Sekka following another
  branch or a pinned commit (`yukimi_config::sekka::Track`) shows that
  instead, with **Back to Nightly** (`--follow sekka=nightly`).
- **Desktops**: the system's own choices, as Sekka declares them
  (`programs.yukimi.choices` in `/etc/yukimi/system.json`): which
  desktops are installed, which starts by default, the login screen, who
  logs in by themselves (a `people` choice: anyone with an account, or no
  one), and the boot splash (a `boolean` choice, `true` or `false`, which
  the helper writes as a Nix boolean).
  - Picking changes nothing. Apply asks, then builds once
    (`change --choose SETTING=VALUE[,VALUE]… --mode auto`).
  - A change the running system can't take now, such as another login
    screen, waits for a restart, and the page offers Restart Now.
  - A default desktop stays among the desktops. An option that needs
    another choice (Aizome's login screen needs Aizome) is offered only
    with it.
  - The helper refuses any setting or value the system doesn't declare.
- **Proposing from the command line**: `aizome-yukimi --choose
  calamares.loginScreen=aizome --early` opens Yukimi with that change
  proposed. A running Yukimi takes it over. Nothing changes until it's
  confirmed and an administrator password is entered.

### Hako (Files)

A file manager in NeXT's spirit: Miller columns as the main view (with list
and icon views as alternatives), a sidebar (Places, the Desk's folder,
disks, Recent, Trash), a path bar, Quick Look on Space (images, text,
PDF first page if cheap), search through `aizome-search`, file operations
with a progress panel (copy, move, trash, restore, delete, rename, new
folder, duplicate, compress and extract with `bsdtar`), Open With, Get Info
(size, kind, dates, permissions), drag and drop with other apps, the
Desktop and the Shelf, image thumbnails cached in
`$XDG_CACHE_HOME/thumbnails` (the freedesktop spec), hidden files toggle,
sorting. Tabs are Aizome's own tab groups, so no tabs inside.

The picture (or icon) in the column view's preview is something to drag
the file by: it goes out of the window as a drag of the file's row does
once it leaves, under the same chip, as a copy for whatever takes it. A
click there is the click it was.

❖ or ⌃ with the wheel, a pinch, and View ▸ Bigger, Smaller and Default Size
(❖+ or ❖=, ❖−, ❖0) size the icons in every view; rows and grid cells grow
with them, text does not. Columns, list and icons each keep a size of their
own (search results are a list), from 16 to 64 points in rows and 48 to 128
in the grid, and the items in view stay in view as it changes.

Open in Terminal, on a folder's menu, on empty space and in File, starts the
default terminal (Settings' choice) in that folder, as a process of its own.
In File it means the one folder selected, else the folder shown. Files, Recent
and the Trash don't offer it; if no terminal can be started, a sheet says why.

Open in New Window, on a folder's menu, shows that folder in a window of its
own; a middle click on a folder's row does the same and leaves the window
clicked as it was. The Trash's listing has neither. In the list's header only
a left click sorts.

A sidebar row's menu has Open, Open in New Window, Open in Terminal and Copy
Path; Recent, the Trash and a disk that isn't mounted have only the first two.
Add to Places, on a folder's menu, lists it under the standard places, and
Remove from Places, on that row's menu, takes it off again. These places are
kept in GTK's bookmarks (`~/.config/gtk-3.0/bookmarks`), shared with other
programs: a change made there shows here, and every line Hako isn't changing
stays as it was. Remote addresses and folders that are gone stay in the file
but aren't listed. If the file can't be written, a sheet says why.

In the path bar, a folder above the one shown opens on a click. A double
click on the folder shown, on the selected file's name or on the empty space
opens the location field with that path selected, ready to copy or replace
(Trash and Recent have no path, so it opens empty); the pencil and ❖L open it
with the caret at the end instead. A right click on a folder's name offers
Copy Path, Open in Terminal (not inside the Trash), Open in New Window and
Edit Path for that folder; the selected file's has Copy Path and Edit Path, the
Trash's Open in New Window. A click in the files, the sidebar or the search
field closes the location field and does what it would have done.

New Document, beside New Folder in File and on empty space, makes an empty
file called Untitled or a copy of one of the files in the Templates folder
(XDG's, `~/Templates` unless set otherwise), then starts a rename. Nothing is
overwritten, the owner can always write the copy, and undo moves it to the
Trash. Hidden files and folders in Templates aren't listed.

Paste Into Folder, on a folder's menu, pastes into that folder instead of the
one shown. A folder can't be pasted or dropped into itself or below, even by
way of a link; a paste that can't go where it was aimed is refused before
anything is written, and what was cut stays cut.

Delete Immediately…, beside Move to Trash in File and on an item's menu
(❖⌥⌫), deletes for good after asking, with no undo. A link goes, not what it
points to. The root folder, the home folder, the Trash, folders that hold any
of these, and a place where a disk is mounted are refused before the question,
and checked again before each item goes. A folder with another disk mounted
further down can be deleted, but that disk is left as it was; one with a folder
of its own disk mounted inside is refused.

Thumbnails are made only of regular files with something in them. One that
can't be made is logged, and the file keeps its normal icon; it's tried again
once the file changes, so a download gets its picture when it has arrived. A
file that changed loses its old picture and preview, in the preview column
and in Quick Look.

Videos, music and PDFs get thumbnails too: `ffmpegthumbnailer` draws a
video, or a music file's cover, and Shiori a PDF's first page
(`HAKO_FFMPEGTHUMBNAILER` and `HAKO_SHIORI` name other programs). Each run is
held to ten seconds and 1 GiB of memory. Videos carry a play badge from 48
points up, and Quick Look asks for a larger picture. A file still being
written waits until it has been left alone for a few seconds. PDFs over
256 MiB and files on network filesystems get none. Music without a cover and
locked PDFs keep their icons without a warning.

Refreshing a listing keeps a still-selected folder's deeper columns
open. If that folder leaves the listing (including Put Back from Trash),
its obsolete columns close and keyboard focus returns to the surviving
parent when needed.

Encrypted removable volumes stay in the file sidebar after unlocking. Hako asks for a volume passphrase before mounting a locked one; Cancel leaves it locked, and an incorrect passphrase can be retried. While unlocking, the prompt waits for the device operation to finish. System volumes and devices hidden by UDisks policy stay excluded from the removable list.

The sidebar also lists, after the system's disk, the volumes of built-in drives the system doesn't run from (a second internal drive; `DisksState::internal_volumes`). UDisks treats them as system devices, so mounting or unlocking one asks for an administrator's password; the sidebar unmounts them and never ejects their drive. Everything on a drive the system uses (a filesystem mounted outside `/run/media`, `/media` and `/mnt`, or active swap), EFI, boot, recovery and swap partitions on any drive, and devices hidden by UDisks policy stay out, as does every built-in volume when `/` can't be traced to a drive (LVM, a live image). The desktop's icons are as before. `nix build .#aizome-checks.encrypted-volumes` checks both lists against real UDisks on disposable VM disks.

### Sumi (Text Editor)

The board's editor: a toolbar with the language pop-up ("Markdown ⌄"), B,
I and </> buttons, and the status "Ln 48, Col 12 · UTF-8 · LF"; line numbers
in `faint`; the current line on the board's 10% `focus` band; Markdown styled as you type
(headings in `blue` 600, code in `green`, emphasis); syntax colouring for
common languages (Rust, Python, JS/TS, C, Nix, shell, TOML, JSON, YAML)
with a small built-in highlighter; Format menu as on the board (Font ▸,
Paragraph ▸, Bold ❖B, Italic ❖I, Code ❖E, Link… ❖K, Heading ▸, Quote,
Copy Style ⌥❖C, Paste Style ⌥❖V); Find and Replace with regex; encodings
and line endings; autosave to a sidecar and restore after a crash; recent
files; open large files quickly.

As built (`apps/sumi`): a window per document. Code keeps the board's ❖E,
so Use Selection for Find (❖E on a Mac) is ⌥❖E, beside Find and Replace's
⌥❖F; Quote is ⇧❖' (heard as ⇧❖" too, which the key types on most
layouts). Unsaved text is kept in `$XDG_STATE_HOME/aizome/sumi/<id>.txt`
and the open documents in `session.json` there, written 0.8 s after the
last change: after a crash or a logout, and after Quit (which keeps
everything rather than asking), the documents come back as they were,
Untitled ones included; closing a window with unsaved changes asks.
Files are read as UTF-8, UTF-16 (by its byte order mark or its zeros) or
Latin-1, with LF, CRLF or CR line endings kept (File ▸ Encoding and Line
Endings switch them; Reopen with Encoding reads again), and saved
atomically, through symbolic links and with the file's permissions.
Files it opens and saves go to `recently-used.xbel` (and Open Recent).
View settings are in `$XDG_CONFIG_HOME/aizome/sumi.toml`.

### Fusen (Notes)

Notes as Markdown files in `~/Notes` (so they're plain, searchable and
agent-readable): a list with search and pinned notes, folders, checklists,
a preview line; the editor is the kit's text editor with light Markdown
styling. Any note can float as a sticky (a small always-on-top window in
the note's colour). Takes "New Note with Selection" from the Services menu.

The toolbar's colour dropdown shows an 8pt square beside each option,
using the same flat dye square as the note list. The selected option keeps
its checkmark beside the square; hovering does not change the dye.

As built (`apps/fusen`): `~/Notes` is made when the first note is
written; a note's file is named after its title (and renamed with it,
when Fusen named it), folders are its subdirectories, and pins and
colours (amber, kamenozoki, hanada, green, rose) are kept in
`~/Notes/.fusen.json`, keyed by path, so the notes stay plain. Files other
programs (agents) change or add show within 3 s; deleting puts a note in
the freedesktop Trash. A click on a task's `[ ]` ticks it; ❖-click opens a
link. A sticky is a utility window on its colour's paper; under Aizome
the compositor's IPC (`float`, `resize`, `move-to-desk`) keeps it above
other windows and puts it back where it was, and Fusen asks where its
stickies are every 4 s, keeping that in `$XDG_STATE_HOME/aizome/fusen/stickies.json`.
While there are stickies, `$XDG_CONFIG_HOME/autostart/org.aizome.Fusen.Stickies.desktop`
runs `aizome-fusen --stickies` at login (the stickies only). `aizome-fusen
--new TEXT`, `--new-from-stdin` and a file (the shell's Services hand
selected text over in one) make new notes; a second launch hands its
request to the running Fusen. Quit keeps the stickies; closing one puts
it away. A failed note write keeps the draft dirty and shows a persistent error
with Retry. Close (including a sticky's decoration) and Quit retry saving first;
if that fails, Keep Open preserves the draft and Retry saves before finishing
the requested exit. Restoring folder access allows recovery without retyping.
Rescans retain dirty notes even when their backing directory is unreadable.
Force termination and session shutdown are not a durable draft-recovery system.
`checks.fusen-save` exercises permission loss, visible errors, cancelled exits,
restored-access retry, sticky close and exact-byte persistence in a packaged VM;
these diagnostic fault injections are component evidence, not ISO qualification.

### Koyomi (Calendar)

Month, week and day views; events with time, all-day, location, notes,
repeat (RRULE subset), alerts; calendars as `.ics` files in
`$XDG_DATA_HOME/aizome/koyomi/`, import and export `.ics`; a small
`aizome-koyomi --agent` user service fires alerts as notifications. Week
numbers and the first day of the week from the locale.

### Tokei (Clock)

World clocks (search cities, with day/night and offset), alarms (repeat
days, label, sound; scheduled as systemd user timers so they fire when the
app is closed, and wake from sleep when asked), a timer and a stopwatch with
laps. Tabular IBM Plex Mono digits.

On World Clock, Shift+Super+Up/Down moves the selected city. The Clock menu
shows those shortcuts and disables each direction at its list boundary.
Alt+Super+Up/Down remains the desktop's Fill/Minimise shortcuts. The
`tokei-reorder` VM check exercises actual packaged input, both boundaries,
unchanged window geometry during city moves, global window controls, and
the saved order after Quit and relaunch.

### Soroban (Calculator)

Basic, Scientific and Programmer (hex, dec, oct, bin; bitwise; word size)
modes; typed expressions through `aizome-search::calc`; a paper tape of the
history that can be copied or saved; keyboard first.

### Tenki (Weather)

Current conditions, hourly for 48 hours and ten days ahead from Open-Meteo
(no key needed), cities found with Open-Meteo's geocoding and the current
place through geoclue; saved places; units (metric, imperial); icons drawn
from Lucide's weather set; a gentle failure state offline.

As built: a sidebar of places (search on top, rows dragged to reorder, the
current location pinned first) and the place showing: the temperature
large in Archivo light, the condition, high and low, an hourly strip with
rain bars, ten days with ranges in the dye ramp (kamenozoki to kohaku) on
one scale, and tiles for feels-like, UV, wind (with a compass), humidity,
the sun and precipitation. The first launch keeps the city of the
machine's time zone and asks once whether to use the location; GeoClue is
asked at city accuracy as `org.aizome.Tenki`, and positions go to
Open-Meteo rounded to 0.01°. **Search for a City** leaves a pending or
failed location search and focuses the sidebar. Disabling location or
closing Tenki cancels its request; a late answer cannot change or save
the position. The shared `aizome-sys` client gives connection setup,
service calls and the position lookup one 20-second deadline in Tenki,
then at most 250 ms to send cleanup without waiting for a service reply.
The shell uses the same client with its existing 30-second deadline.
The private-bus tests stall setup, property reads and cleanup separately;
they never contact the host's location service. Forecasts are cached per place in
`$XDG_CACHE_HOME/aizome/tenki/` (the window opens on the cache and says
"Updated 12 min ago", or "Offline"), places are kept in
`$XDG_DATA_HOME/aizome/tenki/places.json`, and units and the location
choice in `$XDG_CONFIG_HOME/aizome/tenki.toml`. Tests run on answers
recorded once from Open-Meteo (`apps/tenki/tests/fixtures`, re-recorded
with `aizome-tenki --record-fixtures DIR`). NixOS needs
`services.geoclue2.enable = true` and
`services.geoclue2.appConfig."org.aizome.Tenki" = { isAllowed = true; isSystem = false; }`
for the current location (and a working location source, such as
`services.geoclue2.geoProviderUrl` pointed at BeaconDB).

City search debounces each query separately: editing while an older request
waits starts the new query, and old results or errors cannot replace it or
leave it stuck searching. `search_generation` tests hold background replies
and release them in both orders, including Return before the current answer
and clearing the field. `nix/vm-tenki-live-search-test.nix` is a separate
manual packaged UI regression with delayed networking; build its `.driver`
and run it with private `XDG_RUNTIME_DIR` and `TMPDIR` directories. It needs
a reachable Open-Meteo and is deliberately outside the offline flake checks.

### Tansu (Disks)

GParted's job with Aizome's care: pick a disk; a partition map bar
(segments sized by bytes, coloured by filesystem, used space shaded); the
partition table (name, filesystem, label, mount point, size, used, flags);
operations queued and listed (create, delete, format, resize, label, flags,
check, mount, unmount, create a partition table, unlock LUKS) and applied
only after a confirmation that lists them in plain words; SMART health;
images (attach `.iso`/`.img` as loop devices). Manual attachments stay until
Detach, including blank images opened for partitioning; read-only attachments
cannot be written. The system image-mount helper enables automatic detach only
after mounting succeeds, and releases its own loop if probing or mounting fails.
`nix build .#aizome-checks.loop-images` checks these lifetimes against real
UDisks2 and kernel loop devices in a disposable VM, including error recovery.
Invalid or out-of-range typed
partition sizes stay in the create or resize dialog with an explanation;
they cannot queue the last valid size. Correct the text or choose a size with
the slider to continue. `aizome-checks.tansu-size` exercises the packaged
interface on its in-memory sample disks; it does not test real storage.
Ext2/3/4 resizing checks and repairs the unmounted filesystem before either
growing or shrinking it. A failed check stops before changing the partition
size; a failure in a later step is reported with any earlier changes retained.
`nix build .#aizome-checks.tansu-resize` exercises normal packaged Tansu
mount, unmount, grow and shrink controls on a disposable VM disk, checking the
actual filesystem size and preservation of ten files after each resize.
Everything goes through UDisks2 (`aizome-sys::disks`). Tests never use host
disks: unit tests use mocks, and storage integration tests use disposable disks
and loop images inside VMs.

### Kura (Disk Usage)

DaisyDisk's job: scan a disk or folder (fast, parallel, showing progress),
show it as a sunburst of rings by size with the largest items labelled,
drill in and out, a list beside it, a Collector to gather items and move
them to the Trash in one go, Nix-aware (the store's size, with a button
that opens Yukimi's Storage rather than deleting store paths). Every scan
is also written for agents: `$XDG_CACHE_HOME/aizome/kura/index.json` (a
stable, documented schema: the tree to a depth, the largest files and
folders, sizes, modified dates, kinds, and hints such as caches, build
outputs, old downloads and duplicates) and `index.md` (a readable summary of
what could be freed and how), plus `aizome-kura scan [PATH] --json` and
`aizome-kura report` on the command line. Document the format in
`docs/kura-index.md`.

As built: the window opens on the disks (each mounted filesystem with its
used and free space, and the Nix store's size with "Open Yukimi's
Storage", which runs `aizome-yukimi --page storage`), or scans the folder
given on the command line. A scan shows its bytes, counts and the folder
being read, and stops with ❖. ; it runs on a thread per CPU into a flat
arena (allocated and apparent sizes, hard links once, no symlinks
followed, one filesystem, unreadable folders marked): about half a second
for this laptop's 900,000-file home with a warm cache. The results are a
sunburst on the kit's `canvas` (five rings, the dye ramp by top-level
branch and lighter outwards, labels on the largest segments, along the arc
where that's where they fit; hovering lights a segment and names it in the
middle; a click goes in, the middle goes up; the rings move over the
motion time) beside the folder's list (largest first, with each row's
colour, share and size; the keyboard is there after a scan: arrows,
Return to go in, ❖↑ out). Items reach the Collector by dragging a segment
or a row onto it, by Collect in their menu or ❖K; it holds no item inside
another, refuses anything in the Nix store, totals what it holds, and
"Move to Trash…" (❖⌫) asks, then moves it all by the freedesktop Trash
specification. Suggestions (the side panel's other half, and the
toolbar's "179 GB to free") show the index's hints by kind, most
reclaimable first: each with what it frees, its risk as a badge (safe,
low risk, your call), what it is in plain words, its paths (each with
its size and the day it was last modified, largest first or by when
last modified, newest or oldest first; ticked by default when safe or
low risk, never when they're the person's to decide; the first 40 shown,
the rest a click away) and its action. Ticks go in runs: a Select
pull-down offers runs from the top in the list's order (older than a
month or 3 days, modified in the last week, 1 GB or larger), each
saying how many paths it ticks and what that frees, and shows any it
ticks past the first 40; Select None clears them; and a Shift-click ticks or unticks
everything from the last box clicked. The actions: Move to Trash for
caches, build outputs, logs and old downloads; Empty Trash; Open Yukimi's Storage for Nix; the command to
run, with Copy, for containers and Flatpak; and for duplicates, the
copies of each set side by side to keep one. Every action asks first.
Picking a hint moves the rings to the folder holding its paths and dims
everything else; after an action, the folders it touched (and the Trash)
are scanned again and grafted into the tree, and the hints are found
anew. The command line also has `aizome-kura hints [--json]` and
`aizome-kura trash PATH…` (the same Trash, for agents), and `scan`,
`report` and `hints` take `--output DIR` to keep the index elsewhere.
Nothing in NixOS needs configuring; `nix` on the `PATH` lets Kura measure
the store.

### Myaku (Activity)

Independent Aizome application scopes bound process groups, including an editor
opened by Hako. The desktop shell is a launcher, not one application containing
everything it starts. Ordinary descendants and browser helper scopes remain
grouped. `nix build .#aizome-checks.myaku-grouping` exercises actual Hako,
Sumi, Firefox and Myaku launches, independent inspectors, pause/resume and Quit
cancel/confirm without signaling unrelated applications. It is a component test,
not an ISO qualification result.

Port Tatami's Activity (`desktop/tatami/activity` on Sekka's main): apps
and processes with CPU, memory, energy, disk and GPU use; sorting, search,
quit and force quit; graphs of CPU, memory, disk and network over time; the
inspector for a process. Through `aizome-sys::sysinfo`.

Application groups follow identified windows and their process trees: helpers
and commands belong with the app that started them, while a separately
identified app launched from a terminal starts its own group. The desktop
shell and session managers are boundaries. A dedicated application/service
unit can reunite orphaned workers only when its ownership is unambiguous;
sharing a login session or a slice is insufficient. Without compositor window
information, grouping falls back to parentage and explicit application units.
Labels use explicit identities or an unambiguous executable match, never a
generic interpreter name or whichever window happened to be focused.

The inspector's **Grouping** section explains the evidence separately from
each process's **Parent** link. Shared unit membership does not imply direct
parenthood. To inspect the same attribution without opening a window, run
`cargo run -p aizome-myaku --example groups -- NAME` inside `nix develop .#aizome`;
omit `NAME` to include every group. This probe only reads the system.

GPU readings use DRM statistics for AMD/Intel and NVML for NVIDIA (loaded
at runtime, with no NVIDIA dependency on other machines). NVIDIA graphics and
compute process lists are merged by PID without counting their memory twice;
card totals come directly from the driver. The newer NVML memory query separates
driver-reserved memory from allocations, matching `nvidia-smi`'s used figure;
the fallback for older drivers includes reservations. Unavailable counters show
a dash rather than zero. amdgpu leaves out the engines a client hasn't used,
so an amdgpu client listing none is idle, not unknown (the compositor's idle
context on an integrated Radeon, for one).

Across cards, % GPU and % Video are the busiest card's, as their column says:
each card's figure is a share of its own engines, so 18% of an integrated
Radeon and 2% of an RTX 5090 are not 20% of anything. Video memory adds up.
Shared GPU (system memory mapped through DRM's GTT) adds up from the cards
that report it; NVML has no such figure, so the column leaves when only
NVIDIA cards are shown. Most clients are idle at any moment, so at the same
% GPU or % Video the memory held decides: a browser holding 800 MiB comes
before the hundreds of processes that use no card.

In the GPU lens, each card's graph takes a place in the strip along the
bottom, Network's first, then Disk's: how busy it is (violet) and how full
its memory (cyan), over two minutes, with used and total memory above. The
discrete cards come first. With several cards, the table gains a **Card**
column saying which each application uses ("GeForce RTX 5090", "Both"), and
the table can show one card alone: from the toolbar's pop-up beside
Applications, from View ▸ GPUs (which opens the GPU lens from any other), or
by pressing the card's graph (again for every card). The card shown is
framed in the focus colour, as Tansu frames the partition selected; a
graph under the pointer is framed faintly. With one card shown, the table
lists its clients, idle ones holding memory included, with their use of
that card alone; applications on several cards say how many of their
processes use it ("1 of 14 processes"); the status line counts its clients
and gives its clock, temperature and power. The other lenses always show
every card's use, and the inspector gives the selection's use of each card
it uses whichever is shown. The choice follows the card's PCI address
across readings. Cards are named without their maker or codename ("Radeon
Graphics" for "AMD Radeon Graphics (Granite Ridge)"); alike cards add their
bus ("GeForce RTX 4090 · 41:00"), as Myaku's numbering of them would not
match `nvidia-smi`'s.
`aizome-myaku --print` also includes card and application video-memory usage.

The Energy lens is always available, including when no power meter can be
read. Unmeasured values show as dashes, with "No power meter" in the status
line; the selected lens stays open if readings stop.

Choose **View → Energy Meters…**, or click the Energy status, to open a
small live window listing the meters, their watts and whether each counts
toward the total. It explains overlapping readings: a graphics card's
power is already included when the battery supplies the total, and an AMD
package reading is not added on top of RAPL. Unavailable readings are
labelled without assuming why access failed. This optional window uses
the sampler's existing readings and closes independently of the main view.

The processor's meter is its RAPL counters. Only root may read them, as
quick samples can leak secrets (CVE-2020-8694), so Myaku, running as you,
asks Aizome's power meter for them. `aizome-power-meter` runs as root when
something connects to `/run/aizome/power.sock` (the module's
`aizome-power-meter.socket`), with no capabilities, network or writable
files. It reads the package domains at most once a second, as Tatami's
meter does, answers every connection with "NAME ENERGY_UJ RANGE_UJ
READ_US" lines, and exits after a minute without one. `READ_US` is when
it read them, in microseconds of `CLOCK_BOOTTIME`: Myaku's rates are over
the time between two readings, whoever asked for them, and a repeated
answer leaves its last rate standing: at Myaku's one-second frames, the
processor's figure changes every second or two. The package domains are
the `intel-rapl:N` named `package…`: a laptop's `psys` (Intel's platform
domain, `intel-rapl:1` on the X1 Carbon Gen 14) measures the whole
computer, the package included, and is left out. After the computer
sleeps, the first interval is not measured: RAPL's counters went on
through the night while Myaku's clock stopped, so its rate starts over
(the processor shows a dash for a second or two) and no one's energy
grows by it.
`nix build .#aizome-checks.power-meter` boots a disposable VM: the socket
must start the meter as root with no capabilities, and a user may ask it.
A VM has no RAPL counters, so a stand-in then answers on the socket with
a package drawing 20 W, which `aizome-myaku --print`, run as a user, must
report. Reading real RAPL counters as root needs physical hardware.

Without RAPL, an AMD APU's integrated Radeon reports the whole package
(amdgpu's `PPT`, the processor included), and anyone may read it. A Ryzen
7000 or 9000 desktop processor's Radeon (Raphael, Granite Ridge) doesn't:
it sits on the I/O die beside separate core dies, and its `PPT` measures
the graphics alone, about a tenth of a watt with every core busy. Myaku
never takes it for the processor's. Without either, the battery's draw
counts while it discharges. Each discrete card's own meter adds to any of
these: NVML's energy counter, or the card's hwmon meter. A desktop with no
battery (the Granite Ridge and RTX 5090 one) measures through RAPL and the
card's meter. Each meter is shared by use of what it measures: the
processor's (or the battery's draw less the cards') by processor time, a
card's by its clients' time on that card, and what is left is the devices
idling. With only the cards' meters, what uses no card shows a dash.

`cargo test -p aizome-myaku --test gpu` drives the choice from the toolbar,
the strip and the menu on a made-up desktop with both cards
(`fixture::workstation`), and covers figures across cards, other lenses,
cards renumbered or gone, what can't be read, one card and five, and the
smallest window; `--test look` holds its pictures in Night and Day, and
`--test perf` a reading with one card shown (1.2 ms at the median, release,
600 processes). On a machine with NVIDIA compute clients running, `cargo
test -p aizome-myaku --test gpu live_ -- --ignored --nocapture` compares the
sampler with `nvidia-smi` (allowing allocations to change between readings)
and checks that idle amdgpu clients read as idle.

### Nisshi (Logs)

The system journal and the text logs under /var/log, filtered as you type,
with filters suggested by what wrote each message. Console's model in
Aizome's look: places in a sidebar, search with tokens, a message's
details below the list.

- **Places**: All Messages, Errors & Warnings, My Session (your own
  units and processes), Kernel, Crashes (core dumps, segfaults, traps,
  Rust panics), Logins & Security (the auth facilities, sudo, polkit, ssh,
  logind and the login screens), each counted; then the **Sources** that
  wrote the most, counted with the rest of the filter (one with errors
  has a warning glyph), and the **Log Files** under /var/log.
- **Search** matches a message, what wrote it and its unit, in any case
  unless a capital letter is typed. `-word` leaves out, `"a phrase"`,
  `/regex/` (Rust's syntax, over the message), and keys: `app:`, `unit:`
  (`.service` may be left out, `*` matches anything), `pid:`, `level:`
  (that level or worse), `since:` and `until:` (`10m`, `2h`, `14:30`,
  `yesterday`, `2026-10-28T14:30`), `id:` (the catalog id) and
  `FIELD=value`, which the journal itself matches (the boot is read again).
  Words found are drawn in the focus colour. While a key's value is being
  typed, the strip offers the values there are, counted, and Return takes
  the first.
- **Suggestions**: the strip under the toolbar. With nothing selected it
  says what stands out (errors and who wrote most of them, units that
  failed, what crashed, out-of-memory kills, a burst of errors, a message
  so frequent it's a fifth of what shows). With a message selected, it
  offers what fits that message: only its source, its source's
  problems, the topics Nisshi knows its program writes about
  (`src/known.rs`, 21 kinds of program: NetworkManager's Wi-Fi and DHCP,
  the kernel's USB, storage and graphics, sshd's failed logins,
  systemd's failed units, Aizome's displays and input, and more), this
  message's own topics first. Then messages like it and hiding them
  (a message's *shape* is its first line with numbers, addresses, ids and
  quoted names taken out: `src/shape.rs`), its process where its source
  ran as several, its unit, and for a program Nisshi doesn't know, the
  words it uses often and the rest of the journal rarely. Each is counted
  on what's read and offered only when it would narrow what shows.
  Applied, a suggestion is a chip; × removes it.
- **The timeline**: messages over the boot, errors and warnings at the
  foot of each bar, on a square-root scale so a few errors show beside
  thousands of messages. Dragging across it shows that stretch of time;
  a press selects the message nearest that moment.
- **Terminal colours**: what programs write with escape sequences (Aizome's
  compositor through `tracing`, test runners, build tools) shows in the
  theme's colours, red, yellow, green and the rest as Night and Day draw
  them, with bold, dim, italic and underline. Search, shapes, copying and
  export see the plain text; cursor movement, titles and other control
  characters are left out (`src/ansi.rs`). A service's output, which
  journald files at Info, takes the level its line was written with
  (`2026-…Z  WARN target: …`, `ERROR: …`, `[warn]`), and the details say so.
- **Launched apps**: the shell starts an app in a scope named for it
  (`app-aizome-<app ID>-<random>.scope`) and gives its output to the
  journal itself, under the app's ID or a launch's own identifier
  (`aizome-launch-…`, where the shell watches the launch). journald credits
  that output to whatever opened the stream (`cat`, `sh`). Nisshi names it
  after the app, from the scope and the app's desktop entry, so every
  launch of Koe is under Koe. Where an app was launched more than once,
  **This launch** narrows to one attempt (`src/launch.rs`).
- **Details**: the message whole (a core dump's stack trace included),
  when, how long ago, and every field the journal keeps with it, each
  with a button that filters by it. **Around This Time** clears every
  filter and shows a minute either side; **Activity** opens Myaku on its
  process while it runs.
- **Newest first**: the newest message is at the top, as the toolbar's
  **Newest First** says and the Time column's arrow shows; either turns the
  list round (**Oldest First**, the newest at the bottom), and Nisshi keeps
  the choice in `$XDG_CONFIG_HOME/aizome/nisshi.toml`.
- **Live**: new messages of the running boot come in as they're
  written, and the list follows the newest until a message is selected
  (the status line then counts what's new, and goes to it). The toolbar
  picks the boot (this one, the ones before, all of them) and the level.
  A boot with more than 50,000 messages is read newest first; **Read
  Earlier** reads 50,000 more, and **Search the Whole Boot** (Return in
  search) continues through older pages using the same search, including
  source names and text with terminal styling removed.
- **Copy** (❖C) copies the selected messages as journal lines; **Export**
  (⇧❖E) writes what shows as text, or JSON lines for a `.json` file.
- `aizome-nisshi --search TEXT --source NAME --unit NAME --level LEVEL
  --scope problems|mine|kernel|crashes|security --boot N --file PATH
  --cursor CURSOR --launch ID` opens on that, in the running window if
  there is one; `--launch` shows one launch's output, by its identifier;
  `--cursor` selects one message, by the cursor `journalctl --show-cursor`
  prints (another app's "show this in Logs").

As built: the window reads through `aizome-nisshi-helper`, which it runs
as you, and which runs `journalctl --output=json` (only the fields the
list uses; a message's others when it's selected, by its cursor) and
reads /var/log. Each request is data (`src/query.rs`, `src/protocol.rs`):
the helper checks it and builds every argument itself from options that
only read, with journal fields and cursors checked, the environment
cleared and journalctl taken from the system profile. Files are read only
when their real path is under /var/log, opened without following links,
the last 8 MiB of them.

Someone who isn't in `wheel`, `adm` or `systemd-journal` can read only
their own session's journal. The banner says so and offers **Unlock…**:
the window starts a second helper through
`/run/wrappers/bin/pkexec --disable-internal-agent` under the
`org.aizome.Nisshi.read-system-logs` action (`auth_admin_keep`), whose
policy names the helper by its store path in `libexec`. Aizome's polkit
dialog asks for an administrator's password once. That helper reads as
root until **Lock** or the window closes (closing its input ends it and
its reads), and a root-only file (`/var/log/boot.log`) asks the same
way. Cancelling, a refusal and an unavailable dialog are told apart
from pkexec's exit status and its whole message, as Yukimi does. The
Aizome module turns on NixOS's pkexec wrapper for it.

A large boot stays quick: messages are parsed on the reader's thread,
each is classified once as it's read, live arrivals add to the view
rather than making it again, and the overview's suggestions are tallied
as the view is made. A selection's topics are counted a moment after it
shows, and past 30,000 messages search waits for typing to pause before
it filters them all (the field shows each character at once).
`docs/performance.md` has the numbers.

`cargo test -p aizome-nisshi` covers the parser, search, shapes, the
helper's checks and the suggestions on a made-up boot
(`src/fixture.rs`: no message on the machine running the tests is shown),
the window headlessly (`--test ui`), its pictures in Night and Day
(`--test look`), and the real helper over a stand-in journalctl and a
stand-in pkexec (`--test reader`: reading, following, fields, a log
file, and unlocking cancelled, refused and given).
`cargo run -p aizome-nisshi --example sample -- DIR` makes that stand-in
and prints the line to open Nisshi on it. `nix build
.#aizome-checks.nisshi` boots a disposable VM: a user who isn't an
administrator reads only their own journal; with polkit's yes the
installed reader runs as root through the real pkexec wrapper and reads
the system's; another user, with no agent to ask, is refused before it
runs; and as root the reader refuses options, cursors and paths that
aren't reads under /var/log. Real polkit dialogs, and a person typing a
password, are the `polkit-recovery` check's and a desktop's.

### Shashin (Images)

The image viewer the desktop opens pictures with: PNG, JPEG, GIF
(animated), WebP, BMP, TIFF and ICO through the `image` codecs Sidestep
reads with, and SVG through resvg, rendered at the zoom.

- **The window**: the picture on `sunk`, fitted (never enlarged past
  100%); zoom with ❖+/❖−, ❖-scroll and pinches about the pointer, ❖0 for
  100% (a picture pixel to a device pixel, so crisp; nearest pixel above
  200%), ❖9 to fit, double-click between the two; pan by dragging or
  scrolling. The toolbar has ‹ ›, the zoom, the turns, the filmstrip, the
  slideshow and Get Info, with `4032 × 3024 · 37% · 12 of 48` at its right.
- **The folder**: ←/→ (Space, Home, End) step through the folder's
  pictures in Hako's natural order; several files opened together are
  stepped through on their own. F shows a filmstrip of thumbnails kept in
  the freedesktop cache (`$XDG_CACHE_HOME/thumbnails/normal`, shared with
  Hako).
- **Edit**: Rotate Left/Right (❖L/❖R) turn the view until Save (❖S): a
  JPEG's EXIF orientation is rewritten (or added) and not a pixel is
  re-encoded; other kinds are decoded, turned and written again in their
  format (not SVG, nor animated WebP and PNG). Closing with turns unsaved
  asks. Copy (❖C) offers the picture as `image/png`; Set as Wallpaper ▸
  Night, Day or Both first decodes the file with the desktop's renderer,
  then writes `appearance.wallpaper_night`/`_day` and asks the compositor
  to `reload-config`. Wallpapers support PNG, JPEG, GIF (the first frame),
  WebP, BMP, TIFF and ICO; SVG viewing works, but SVG wallpapers are not
  supported. Unreadable, corrupt or unsupported files leave both existing
  wallpapers unchanged and show an error. The setting keeps the source
  path, so the image must remain there. Show in Hako (⌥❖R) runs
  `aizome-hako --select`; Move to Trash (❖⌫) follows the freedesktop
  Trash, and Undo (❖Z) puts the picture back. Get Info (❖I): kind,
  dimensions, size, dates, where, and the camera, lens and settings from
  the EXIF (`kamadak-exif`).
- **Viewing**: full screen (⌃❖F, or the desktop's), and a slideshow
  (⇧❖F, five seconds a picture, Esc ends it).
- **Speed**: pictures decode on the kit's workers; a camera's EXIF
  thumbnail shows first; the next and previous pictures are read ahead;
  every frame at rest is a drawing made for exactly that zoom, drawn one
  to one (see `docs/performance.md` for what that costs).
- One instance: a second launch hands its files over
  (`aizome-app.shashin.sock`).

### Shiori (Documents)

The PDF reader the desktop opens documents with. hayro (a PDF renderer
in Rust, Apache-2.0 OR MIT; bitemyapp's fork of it) reads and draws them,
in a process of its own for each document; why hayro, and how the reader
is put together, is in `docs/shiori.md`.

- **The window**: the pages in one column on `sunk`, each on a hard
  shadow, fitted to the window's width at first. Zoom with ❖+/❖−,
  ❖-scroll and pinches about the pointer, ❖0 for 100% (a page point to a
  screen point), ❖8 to fit the width, ❖9 the page. The toolbar has the
  sidebar, the previous and next page, the zoom and Find, with
  `Page 12 of 340 · 125%` at its right, which asks which page to go to
  when pressed. Full Screen (⌃❖F) shows the pages alone, and Find while
  it's open; Escape leaves it.
- **Moving about**: scrolling, Space and ⇧Space, Page Up and Down, the
  arrows (← and → turn pages when the page fits across), Home and End;
  dragging with the middle button, for pages zoomed wider than the
  window; Go ▸ First, Last, Previous and Next Page, and Go to Page…
  (⌥❖G). Scroll bars show along the right and, for wide pages, the
  bottom, while scrolling. The sidebar (⌥❖S) shows each page small, or
  the document's contents (its outline), which it opens with when it has
  one; the entry being read is marked as you go.
- **Text**: drag to select (across pages, scrolling on while held past
  the window's edge), double-click a word, triple-click a line, ⇧-click
  to extend; ❖C copies (unless the author forbade it), reading first the
  text of pages passed over, ❖A selects the page's text, and Escape lets
  the selection go. Find (❖F) searches the whole document from the page
  being read, case-sensitively if asked, and shows each hit in yellow and
  the current one in orange; ❖G and ⇧❖G go through them, and Escape
  empties the field, then closes it.
- **Links** within the document go to their place; web and mail links
  open in their apps (no others: a document can't start programs). The
  toolbar says where the link under the pointer goes. A click follows
  it; a drag from it selects its text.
- **Locked documents** ask for their password; Get Info (❖I) shows the
  title, author, pages, page size, PDF version, what made it, when it was
  made and changed, and whether it's encrypted.
- **Your place**: each document opens where you left it, at the zoom
  and with the sidebar you left it with
  (`$XDG_STATE_HOME/aizome/shiori/places.json`, the newest 400). A file
  that changes while open (a LaTeX build, a download finishing) is read
  again where you are; one that's half written leaves the last version
  showing, and still drawn as you zoom and move about, until it's whole.
- **Robustness**: a page that makes hayro panic, keeps it busy over 20
  seconds, or brings its worker down costs that drawing of that page
  ("This page couldn't be drawn"), not the window; it's tried again at
  another zoom, unless it's failed at two already. When a worker goes,
  Shiori starts another, says so in the toolbar for a few seconds, and
  carries on; if it gives up, Find says the search stopped.
- **Speed**: tiles of 1024 device pixels, drawn for exactly the zoom and
  the screen's scale and copied one to one; the page above and the page
  below drawn ahead and kept; scrolling moves what was drawn and draws
  the strip that came into view. A zoom shows in the next frame, the last
  zoom's drawings scaled to it, and sharpens as the new ones come.
- One instance: a second launch hands its files over
  (`aizome-app.shiori.sock`); each document has its window.
- **Thumbnails**: `aizome-shiori --thumbnail SIZE INPUT OUTPUT` writes a
  PNG of the first page on white, its longer side SIZE pixels (up to
  2048), and opens no window. It has 1 GiB of memory, and its exit status
  tells a document that needs a password (3) from one that can't be read
  (4).
- Not yet: printing, filling in forms (they're drawn), making
  annotations, two pages side by side, and turning pages.

### Utsushi (Media Player)

**View → Playback Statistics** (⇧❖I, or I over the picture) opens a separate
window that updates once a second while visible. It shows the current file,
position, chapter, speed and bit rate, video dimensions and decoder, frame
path and counts, display feedback, and the audio track and output. Playback
remains usable with the window open. Frame counters accumulate since Utsushi
started; presentation feedback and refresh rate depend on the compositor.

Films, clips and music, played with as little work as the machine can
do them with. It opens what FFmpeg reads (MP4, Matroska, WebM, QuickTime,
AVI, MPEG transport streams, MP3, AAC, FLAC, Ogg, Opus, WAV and the
rest); folders play their files in Hako's natural order.

- **The window**: the picture fitted in it (letterboxed in black) over a
  bar of controls: previous and next (or chapters), play, the time, the
  timeline (chapters part it; under the pointer it says the time there
  and its chapter), what's left (or the length: click it), volume,
  Subtitles and Audio, speed (while it isn't 1×), full screen. Opening a
  video sizes the window to its picture, up to most of the screen. In
  full screen the bar floats over the picture's foot until the pointer
  rests for 2.5 seconds off it (or leaves the window), and the pointer
  hides with it; it stays while paused and while its Subtitles and Audio
  or speed menu is open, and goes 2.5 seconds after playing resumes, the
  menu closes, or the window comes back from another Desk. A song
  shows its cover (its own, or a tile in the dye), its title, and who
  made it on what album when; with several queued, the queue beside it.
- **Keys**: Space or K plays and pauses; ←/→ five seconds (⇧ one, ⌥ a
  minute), J/L ten; ↑/↓ volume, M mute; Home the start; Page Up/Down
  chapters; , and . a frame (paused); [ and ] slower and faster (½× to
  2×, the pitch kept); 0–9 a tenth of the way along per digit; C the next
  subtitles, Z and X them a tenth of a second earlier and later; F full
  screen; ⇧N and ⇧P the next and previous item; S the picture to
  Pictures/Screenshots, ❖C to the clipboard. A click
  on the picture focuses the player without pausing, a double click is full screen, the
  wheel is volume. The keys stay with the picture after a click in the
  bar (Tab moves them into it). Files dropped on the window play.
- **Subtitles**: embedded text (SubRip, ASS/SSA, WebVTT, MP4's) and
  pictures (Blu-ray PGS, DVD, DVB), and files beside the video with its
  name (`Film.srt`, `Film.en.srt`), which show by themselves, as do
  tracks marked default or forced; Add Subtitle File… for others. Text
  is set in Archivo on a dark box, sized to the picture; ASS styling is
  reduced to italics and top placement. Subtitles ▸ Show Earlier and
  Show Later move them for a file timed to another cut, until Original
  Timing or the next item.
- **Where it was**: a film over five minutes long opens where it was
  left (with Start Over for a few seconds), unless that was in its first
  thirty seconds or its last (half a minute, or the last twentieth of a
  long one: the engine's `resume_point`, which Chanoma follows too).
  Open Recent keeps twenty items.
- **The desktop**: MPRIS (`org.mpris.MediaPlayer2.utsushi`, served by
  `crates/aizome-mpris`, shared with Chanoma) for the menu bar's media
  widget and the media keys; one instance, later launches
  handing their files over; Media Info (❖I) says what the file is and how
  it's being played.

Utsushi is Aizome's default for all the video and music formats it advertises,
including WMV, 3GPP2, OGM, AIFF, Monkey's Audio, WavPack and WMA. Your own
Open With/default-application choices take priority, and other desktop
sessions keep their defaults.

**Why it's light.** The engine is `crates/aizome-media` (FFmpeg through
`ffmpeg-sys-next`, PipeWire through `pipewire-rs`); the window shows its
frames through the kit's video element (`docs/kit.md`, Video). Chanoma
plays through it too, and both take from it what it plays (`files`: by
name, and where to carry on) and the subtitles' cues as they come
(`Cues`).

- Video decodes on the GPU through VA-API where the codec and driver
  allow (H.264, HEVC, VP9 and AV1 on recent Intel and AMD), on the
  compositor's own GPU, and each frame goes to the compositor as the
  decoder left it: a dmabuf on a subsurface of the window, imported once
  per decoder surface. Nothing copies or converts a frame. While nothing
  covers the picture, the video is the window's topmost surface, which
  a compositor scanning out on KMS planes (Aizome's on its DRM backend)
  can show without composing it. Subtitles set in a letterbox's bar
  leave it so; only what really overlaps the picture (subtitles over
  it, the full-screen controls) puts it under the window's drawing.
  Frames carry their time (wp_commit_timing_v1) and are shown half a
  refresh early, so each lands on the nearest refresh.
- Out of sight, nothing decodes: a run of frames the compositor didn't
  show (minimised, another Desk, covered by a full-screen window), or
  the window saying it's suspended, stops the video and drops its
  packets; audio plays on. Back in sight, it goes back to the keyframe
  before now and catches up before showing (a moment's still frame).
- Audio decodes ahead in bursts into a four-second ring, and the
  demuxer sleeps until the ring is down to a second: about one wakeup a
  second. PipeWire takes it in long graph cycles (170 ms for music,
  40 ms with a picture). Pausing drops what the graph held and steps the
  ring back to what was being heard, so pause and seek are immediate
  whatever the cycle. Aizome's module raises PipeWire's cycle limit to
  8192 frames so the long cycles are granted (`default.clock.max-quantum`).
  Streams asking for short cycles still get theirs, and while one plays
  the whole graph runs at its cycle: the shell's sounds, and Settei's
  preview of the alert, ask `pw-play` for 20 ms, so the graph runs at
  1024 frames while one plays and goes back to music's 8192 after. With
  nothing on long cycles, such a sound starts within a short one. Over
  music it waits for the sound card to play out what it already holds,
  one to two of music's cycles (170 to 340 ms; PipeWire doesn't drop
  them), where with PipeWire's usual limit of 2048 frames it would wait
  40 to 85 ms. The limit is the whole system's:
  other streams asking for more than 2048 frames get longer cycles too
  (`pw-play` left at its default 100 ms gets 4096 frames), and those
  asking for nothing run at the graph's cycle, which is long while music
  plays.
- The window redraws a digit a second, and nothing in full screen with
  the controls gone, or while paused, except for subtitles.
- Software decoding (no VA-API, or a codec the GPU lacks) runs on
  several threads and converts each frame once, with swscale, into
  shared memory; so does a compositor without dmabufs (pixman).

Measured on an Intel Core Ultra 7 365 laptop with Aizome's compositor
running headless on its GPU (GLES; headless can't use planes, so the
compositor composes every frame for every player), a 1080p24 H.264 file,
over 30 seconds with sound off: Utsushi 1.2% CPU and 115 context switches
a second; mpv `--hwdec=vaapi --vo=dmabuf-wayland` 2.2% and 405; mpv
`--hwdec=vaapi --vo=gpu-next` 3.5% and 376; mpv with Sekka's `mpv.conf`
(which then decoded in software) 11.3% and 401. Music (a 3-minute MP3,
muted): Utsushi 0.4% and 46, with PipeWire's daemon at 50 a second;
`mpv --no-video` 1.0% and 246, the daemon at 99. That machine's PipeWire
was capped at 2048-frame cycles (before the module's change); see
`docs/performance.md`.

As built, the limits: no gapless playback between songs; colours are
the compositor's YUV conversion, which Aizome doesn't yet tell BT.709
from BT.601 (no wp_color_representation), so HD video's colours can be
slightly off; HDR shows as standard range; no playlists or streaming
services; ASS subtitles lose their styling. Addresses
FFmpeg reads (http, https, rtsp) open from the command line and through
MPRIS, but the window has no Open Location yet, and a stream that can't
seek plays without stopping its video out of sight.

`cargo test -p aizome-media` plays the fixtures in
`crates/aizome-media/tests/fixtures` (made by `make.sh` there) in
software with no sound server and no window: opening, playing to the
end, pausing, seeking, subtitles, chapters, tags and covers, speed, and
video stopping out of sight while audio plays on. It also checks that
replacing an existing silent fallback releases its output lease and
restarts the playback clock. `cargo test -p aizome-utsushi` drives the
window through the kit's harness with the real engine: the picture's
place, subtitles in the letterbox or over the
picture, full screen's controls (hiding again after a pause, a Desk
switch, or the pointer leaving a control), keys and where they go, seeks
in a row, a song, Media Info, and folders.
`UTSUSHI_STATS=1` logs the pipeline and frame counts every five seconds.

### Annai (Welcome)

A welcome window shown once at first login and from Help ▸ Aizome Tour:
short pages that make Aizome's ideas plain, each with a small live
illustration drawn with the kit's canvas in Aizome's look (no
screenshots): Welcome (the mark, the name and 藍染), Tabs, the menu bar and
the menu at the pointer, the palette, the Toolchest, Desks and the
Deskbar, Super as the command key, and Make it yours (buttons that open
Settei's Appearance, Displays, Network and Keyboard). ←/→ and Return
step; a "Show at login" checkbox.

`aizome-annai --first-run` shows it only if it has never been shown (or
"Show at login" is on) and exits at once otherwise; what it remembers is
`$XDG_STATE_HOME/aizome/annai/state.json`. The session starts it through
`apps/annai/data/org.aizome.Annai.Welcome.desktop`, an XDG autostart entry
(`OnlyShowIn=Aizome`) installed into `/etc/xdg/autostart`.

### Koe (Dictation)

Speak, and the words are typed into the app in front: ❖⌥D to start and
again to finish, recognised on this computer by Whisper (whisper.cpp,
on the graphics card through Vulkan where there is one). Ported from Koe,
its own repository until it joined Aizome; see `docs/koe.md`.

As built: a window of two pages and a session service. **Dictation**
sets everything up without a terminal: Download a Model and Turn On (Base,
148 MB, checked against a pinned SHA-256; nothing is downloaded until
asked), the switch (the service now and at each login, through the unit's
`ExecCondition`, so it runs only for those who turned it on), the models
(download, use, remove), language, translation, the graphics card, what
happens to the words, finishing after a pause, and the shortcuts, which
turning it on adds to `[keys.bindings]` when ❖⌥D and ❖⌥⎋ are free. With
dictation off, the shortcut opens Koe. Settings are saved as they change
in `$XDG_CONFIG_HOME/aizome/koe.toml`, and the service takes them up
between dictations without restarting. **Vocabulary and Teaching** keeps
packs of words (hints and approved corrections, shareable as `.koe.json`)
and records reviewed examples for training later. The service
(`aizome-koe daemon`) puts its microphone in the systray, pastes through
the compositor's IPC after checking the focus and the lock, and keeps
audio and transcripts in memory. `aizome-koe` also has the commands
scripts and agents use (`record`, `status`, `watch`, `model`, `packs`,
`words`, `examples`, `enable`, `disable`).

### Chanoma (TV)

The family television: streaming services, films and shows from the
disk, and games, all from a game controller, with a grown-up's PIN on
what the kids may watch and play, and for how long. It comes with Aizome,
with its game cores and, where unfree packages are allowed, Google
Chrome for its streaming services (`programs.aizome.chanoma.enable =
false` leaves it out); the television's own account is made in Settings
(below, and [docs/chanoma.md](chanoma.md) for how it works).

- **Home** is shelves of tiles under spaced captions: *Keep playing*
  (games where they were left, with a picture of where; shows and films
  part watched), *Watch* (the services), *Games*, *Films and shows*, and
  the grown-ups' door. A shelf with more than shows starts with the way
  to all of it (*All games*, *Everything*). While folders are read, the
  header says which, how far through, and how many files so far. The
  Games screen's systems are tabs that scroll to keep the chosen one in
  sight, named beside the title too. It's Aizome's look at twice the
  size, for a room: the theme's colours (Night, Day or High contrast,
  and the focus colour from Settings), square flat faces, Archivo and IBM
  Plex Mono, the kit's icons. A service's tile is its colour on a square
  with its initial and its name, never its logo. The tile the controller
  is on wears the focus ring, its name under it. The arrows or the left
  stick move, held they repeat; the confirm button opens. The hints along the foot show the
  controller's own buttons: Xbox's letters in their colours, PlayStation's
  shapes, Nintendo's letters (with A, on the right, saying yes), or for
  any other controller the four buttons as a diamond with the one meant
  filled in; keycaps for a keyboard. The header is the menu bar's without
  the bar: Aizome's mark and Chanoma's name, then at the right grown-up
  mode, each controller with its player number and battery, the time left
  today, and the clock as the menu bar sets it (24 or 12 hours).
- **Only a controller**: Bluetooth controllers, paired once in the
  settings, reconnect by themselves when switched on. Chanoma holds them
  exclusively while it runs. The Home button (or, on a controller
  without one, Select and Start held for a second) always brings up a
  menu with the way back: over a game it pauses it; over a service, a
  film, a menu, Home. Without a controller a banner says how to wake
  one; a game whose player 1 goes away pauses until they're back. A
  keyboard and a mouse always find the way home too: Home or F1 (even
  over a service's page, which never hears them) and Esc; the hints along
  the foot are buttons to click; and the pointer brings a bar with *Home*
  down from the top of the screen over a game, a film or a page.
- **Games** play through libretro cores that Chanoma drives itself (the
  emulators RetroArch uses, without its menus): the NES, Super NES, Nintendo 64, Game
  Boy, Game Boy Color and Advance, Mega Drive, Master System and Game
  Gear, PC Engine, PlayStation, Atari 2600 and Lynx, Neo Geo Pocket and
  WonderSwan. Games are found in the folders by their system's folder
  name (`snes`, `Super Nintendo`, `gba`…) or their extension. Each shows
  its box: one beside it (`Game.png`, Batocera's `Game-thumb.png`, what
  EmulationStation's `gamelist.xml` names, or in `media/`, `boxart/`,
  `images/` or libretro-thumbnails' `Named_Boxarts/`), else one fetched
  from libretro-thumbnails by the name its database knows it by and kept
  (a switch turns that off), else where it was left, else a sprite of
  squares in its system's colour made from its title. Y, or typing on a
  keyboard, searches by name: Home searches games, films and shows;
  Games searches its current tab's games; films search films and shows.
  Only titles the viewer may open appear. A game's own
  saves are kept as they change; leaving it keeps exactly where it was,
  and the next start carries on from there. The picture is enlarged with
  square pixels and letterboxed to the console's shape; sound plays with
  short latency; controllers rumble where the game asks. PlayStation
  games play with OpenBIOS, a free stand-in for the console's own BIOS,
  which can't be shipped: forty games checked against Sony's started and
  played alike, some a few seconds slower to load. A BIOS dumped from a
  grown-up's own console, put in `~/.local/share/aizome/chanoma/system`,
  comes first. A big collection stays manageable: a whole system turned
  off with one switch, demos, betas and prototypes left out, and each
  game shown once, in the household's region's release, read from the
  tags in No-Intro's and Redump's names. *Search every drive for games*
  lists the folders of games at home and on every drive plugged in, each
  a switch. Folders are read through Aizome's shared files index
  (`docs/files-index.md`), so a second look reads only what changed; a
  slow drive's first look takes minutes, and happens once a folder is
  added, not while browsing. Games may be zipped, as cartridge sets
  come, in a folder named for their system. Each game says its year,
  genre and how many can play (from libretro-database's game databases,
  installed with Chanoma, found by name or, for a renamed file, by
  what's in it), and with two controllers on, Home offers the games two
  can play together.
- **Services** open full screen in Google Chrome (or Chromium), each in a
  browser profile of its own, so a grown-up signs in once (in grown-up
  mode) and kids never see a sign-in, an address bar or a tab. The controller drives the page: the left stick moves the pointer
  and the confirm button clicks, the right stick scrolls, the arrows are
  arrow keys (seeking in players), Back is Escape (held, the browser's
  Back), X or Start plays and pauses, Y is full screen, the shoulders move
  between a page's controls. YouTube opens its television interface,
  driven with the arrows. Windows a page opens are closed. Grown-ups can
  add any website. Under each service that needs an account, the Watch
  settings say what to set up in it for kids: a kids' profile in most,
  YouTube TV's own ratings filter, and for Fubo that it has neither. In
  kids' mode a page stays on its service: a link or
  a button that would go anywhere else leaves the page where it is, and a
  note says that's outside the service (a website a grown-up added stays
  on its own site). In grown-up mode, where a grown-up signs in, a page
  goes anywhere until kids' mode comes back.
- **Chanoma's keyboard** comes up along the foot of the screen when the
  controller chooses a text box on a service's page (a search, a
  sign-in), or with Select. What's in the box shows above its keys
  (dots for a password), as the box may be under it. The arrows or the
  stick move between keys and the confirm button types one; X deletes, Y
  is a space, the shoulders move along what's typed, LT is capitals, RT
  the symbols, and Start is Enter, which sends it and puts the keyboard
  away; B puts it away too. YouTube's television interface has a keyboard
  of its own, which the arrows work, so Chanoma's doesn't come there. A
  box inside another site's frame on a page (some sign-ins) takes Select.
- **Films and shows** from the folders: a folder of episodes is a show
  (with its `poster.jpg`, past its seasons' folders), a lone video a
  film; videos in a system's folder (`roms/snes/videos`) are games'
  clips, and left out. New ones wait for a grown-up's approval by default,
  as games do; each film and show is a switch for kids. They play
  through Utsushi's engine; the confirm button plays and pauses, left
  and right skip ten seconds, the shoulders go to the previous or next
  episode, and the next plays by itself. Where each was left is kept,
  and a film carries on where Utsushi would carry it on. Back is the
  film's menu: its subtitles (a subtitle file beside it counts) and its
  language, where it has more than one, chosen there and kept for the
  show's next episodes and the next time. Subtitles show in large type
  on a dark band, under the picture where there's room. The media keys
  and the menu bar's media controls play, pause, skip and stop a film,
  as they do Utsushi's.
- **Grown-ups** unlock with the PIN, pressed on the controller as a
  console's passcode is: four to eight presses of the arrows, the
  shoulders and the top and left face buttons. Each press shows as the
  same dot and nothing lights, so a kid watching sees that a button went
  but not which; the no button takes the last press back. A PIN is the
  buttons' places, so it's the same presses on any controller (Xbox's Y
  is Nintendo's X: the pad marks where each is). Each button in the
  legend is numbered 1 to 8, and on a keyboard those digits press them,
  as do the arrows, Page Up and Down, Tab and Space. Three wrong ones
  are free, then the pad waits, longer each time, and a restart doesn't
  reset that. A forgotten PIN is chosen again after signing in with the
  password of the computer's account (*Forgot it?* on the pad, Start).
  In grown-up mode everything shows, nothing counts against today's
  time, and the settings open: limits for weekdays and for the weekend,
  bedtime and waking, more time today; which services kids see; which
  games show, and which kids may play, a system at a time (new ones wait
  for a grown-up's say, unless set to show at once); the folders, one
  list for games, films and shows, each saying what it holds, how far a
  look through it has got, or that its drive is out (a folder is added
  with the controller in a picker of Chanoma's own: it opens on
  *Suggested*, the folders that look like a collection, a drive's `roms`
  or a `Movies`, found from the top two levels of home and each drive,
  so a drive just plugged in answers at once; or any folder is browsed
  to, places down the left and a folder's folders on the right, each
  saying what's directly in it); pairing controllers and setting up the
  buttons of one Chanoma doesn't know; the PIN; leaving Chanoma.
  Grown-up mode locks itself after a while untouched (never in the
  middle of a film or game).
- **Time** counts only while something plays. Five minutes before the
  end, and one, a note says so. At the end the game is kept where it was
  left and the service or film closed, and a friendly screen says that's
  all for today (or, at bedtime, goodnight, with when it opens again). A
  grown-up's PIN there gives fifteen minutes, half an hour or an hour, or
  carries on in grown-up mode.
- **A television** (`programs.aizome.chanoma.autostart`, with
  `services.displayManager.autoLogin`): it comes on with the computer and
  starts again if it ever stops unasked. Kids can't close it; leaving
  takes the PIN.

`aizome-chanoma --reset-pin`, from a grown-up's terminal, forgets the PIN
(the next start asks for a new one). Chanoma keeps its settings in
`$XDG_CONFIG_HOME/aizome/chanoma.json` (JSON rather than TOML: a day
without a limit is a null in a list, which TOML can't hold).

### The file chooser (portal)

Not an app of its own: the window other apps open and save with. Apps
ask `xdg-desktop-portal` for a file chooser (Chromium, Chrome and
Electron apps such as VS Code, Obsidian, Slack and Signal; Zed; Flatpaks;
Firefox and GTK 3 apps, which the session's `GTK_USE_PORTAL=1` sends
there), and in Aizome sessions `aizome-portals.conf` routes
`org.freedesktop.impl.portal.FileChooser` to `aizome-portal`, which D-Bus
starts as `aizome-portal.service` when it's first asked.

It is Files in miniature, built from Hako's model and look: Hako's
sidebar (Recent when opening files; Home and the person's folders; the
current Desk's folder; the system's disk and mounted volumes), its path
bar from Home (or the Computer) down, and the folder as a list with
Name, Date Modified, Size and Kind, sorted by a header or View ▸ Sort
By, folders first. What the app asked for decides the rest:

- **Open**: files, several with ⇧ and ❖ when the app allows; or folders
  (Choose takes the folder selected, or the one the chooser is in). A
  folder activated is gone into, not chosen.
- **Save**: "Save as" on top, with the app's name for the file; a name
  can be a path (`Drafts/x.md`, `~/Documents/x.md`), and a folder's path
  goes there. A file that's already there is replaced only after asking.
  Save As starts in the file's folder with it selected.
- **Save Files** (several files at once): a folder; names already there
  get a number, as Files keeps both (`notes 2.md`).
- **Filters** in a pop-up (patterns matched without regard to case, and
  MIME types through the shared MIME-info database, subclasses
  included); saving, a name ending in one filter's extension takes the
  next one's. The app's **choices** show as pop-ups and checkboxes, and
  go back with the answer; so does the filter, and Open's files are
  writable.
- The Go menu: Back ❖[, Forward ❖], Enclosing Folder ❖↑, Recent ⇧❖F,
  Home ⇧❖H, Desktop ⇧❖D, Documents ⇧❖O, Downloads ⌥❖L and Go to Folder…
  ⇧❖G (a path, or a file to select). New Folder ⇧❖N where things are
  saved or folders chosen; View ▸ Show Hidden Files ⇧❖.; Return accepts,
  Escape cancels, as does closing the window.
- It remembers in `$XDG_STATE_HOME/aizome/portal/file-chooser.json`
  where each app last chose (apps outside a sandbox mostly have no app
  id, so theirs is the last folder chosen), whether hidden files show,
  and the order. Otherwise it starts where the app said, then in the
  current Desk's folder, then at home.

As built: the service (`aizome-portal`) holds no window. Each request
runs `aizome-portal --file-chooser` with the request as JSON on its
standard input and reads its answer (`null` for cancelled) from its
standard output; the frontend closing the request
(`org.freedesktop.impl.portal.Request.Close`) ends that process and
what it started. The chooser imports the window the app exported
(`parent_window` `wayland:<handle>`, xdg-foreign v2, through Sidestep's
`WindowOptions::foreign_parent` and the kit's
`WindowSpec::foreign_parent`), so the compositor places it over that
window as its dialog; X11 parents and unknown handles leave it on its
own. At most 16 choosers are open at once.

Qt apps keep Qt's dialogs (the session's `QT_QPA_PLATFORMTHEME=gtk3`
draws GTK's), and GTK 4 apps outside a sandbox keep GTK's unless they ask
the portal. Aizome's own apps keep the kit's file panel (`cx.open_panel`,
`cx.save_panel`), a sheet in their window.

`cargo test -p aizome-portal` covers the request and answer on the bus
(`tests/service.rs`, a private D-Bus with a stand-in chooser: the
request handed over, each answer, `Close`), the chooser in every mode on
the kit's stand-in platform (`tests/chooser.rs`), and its pictures in
Night and Day (`tests/goldens.rs`). With the binary built,
`AIZOME_PORTAL_TEST_BIN=target/debug/aizome-portal cargo test -p
aizome-comp --test portal -- --include-ignored` runs the chooser under
a headless compositor over a test window that exported itself: it is
that window's dialog, has the keys, and opens a file with ↓ and Return.
These are component checks, not a check of the installed session.
