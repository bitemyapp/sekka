# The login screen

`aizome-greeter` is Aizome's login screen. greetd runs it as its greeter.
It shows every session the computer has: Aizome, other desktops and window
managers, and X11 ones. It looks like Aizome's lock screen, because it draws
with the same pieces (`aizome-face`).

## What it shows

- The wallpaper under the kachi scrim, by night or by day (Night from
  18:00 to 06:00), the time in IBM Plex Mono and the date, and the mark at
  the foot, as on the lock screen.
- The computer's name at the top left, and the power button at the top
  right. Its menu has Sleep, Restart and Shut Down; F3 opens it too.
- **The people.** With more than one person, their pictures are in a row.
  The selection has the focus rail under it. ← and → move it, and Return
  or a click picks. Pictures are AccountsService's, set in Settings; without
  one, the initial shows on the selection colour.
- **The password**, once someone is picked. Their picture and name sit
  above the field, which has the focus rail. A wrong password shakes the
  field and says *That password didn't work. Try again.* (*That PIN
  didn't work*, for the TV account's PIN, typed or pressed). PAM's other
  questions and messages show too (a code, a key to touch). Caps Lock is
  pointed out.
- **The session**, under the field: the one that will start. Click it, or
  press F2, for the menu of every session. Type to filter, and Return picks.
  Each person's last session is picked for them next time, and the default
  (`defaultSession`) for someone new.
- *Log in as someone else*, or Escape, goes back to the people.
- Without a list (`user_list = false`), or with nobody on it, the user name
  is typed.
- **The TV account** (`aizome_sys::tv`, made in Settings), last in the row
  as a television. Its session is Chanoma's alone, whatever's picked, so
  no session is offered, only *Opens Chanoma*. With nothing to sign in
  with it shows Start, and starts only when that's chosen (logging out
  of it doesn't start it again); with a PIN, the field takes digits and a
  controller presses them on the PIN pad.
- **A game controller** (`pads.rs`). The button with a controller on it,
  beside the power button, says what a controller does here. Any
  controller is read from the start, listening only, and changes nothing
  until one of its buttons is pressed (or its arrows or stick pushed): that
  first touch shows a ring round what it's on and its buttons along the
  foot, hides the pointer, and does nothing else. The arrows or the stick
  move between the people, the field, the session, *Log in as someone
  else* and the buttons at the top; yes chooses and no goes back, each
  controller's own (Nintendo's the other way round); Start logs in; Home
  (or Select and Start held) opens the panel about controllers. A password
  is typed on Chanoma's on-screen keyboard (`aizome-sofa`), which comes up
  by itself with the field raised above it; the TV account's PIN on its
  PIN pad, sent as soon as it's as long as the one set. A key typed or the
  pointer moved (off the controller's panels) puts it all away, and the
  login screen is the keyboard's and the mouse's again.
- **HDMI-CEC television control** (`aizome_sofa::cec`). When a `/dev/cec*`
  adapter is present (such as a DP/USB-C-to-HDMI adapter with DP-AUX CEC
  tunneling or a USB CEC bridge) and `cec` is enabled, the login screen
  wakes the television and switches to its HDMI input on startup, after
  system resume, when a game controller connects, or on activity after
  60 s idle. The television's remote control (arrows, OK, Back, Home,
  digits, Clear) navigates people, the on-screen keyboard, the TV
  account's Start or PIN pad, and the power menu without needing a
  controller or keyboard. On login, the greeter releases `/dev/cec*`
  before greetd starts the session.

Whoever logged in last starts at their password. Other displays show the
wallpaper and the time.

The login screen uses the last logged-in person's saved per-display scales
(or the only person's, before the first login). Aizome publishes those scales
to AccountsService when the session starts and when the saved display settings
change. Integer and fractional scales use the same display matching as the
session. With no saved preference, the compositor detects the scale from the
display's DPI as usual.

## How it runs

greetd starts `aizome-greeter` as the `greeter` user, in a logind session
of the greeter class. The greeter then:

1. **Starts the compositor.** It runs Aizome's compositor as its child,
   without the shell, Xwayland or the session plumbing
   (`aizome --backend udev --no-shell --no-xwayland --no-session`), on a
   socket of its own, with `PR_SET_PDEATHSIG`. If the greeter dies, the
   kernel stops the compositor. If the compositor dies, the greeter loses its
   display and exits. Either way greetd starts the greeter again. On the way
   out the greeter stops the compositor and waits for it, so the display is
   free before the session starts.
2. **Shows a surface on each display.** Each is a layer-shell surface on
   the overlay layer. The keyboard goes to the display with the login.
3. **Talks to greetd**, on one connection on a thread of its own:
   `create_session` for the person picked, the answers to PAM's questions,
   then `start_session` with the session's command and environment
   (`XDG_SESSION_TYPE`, `XDG_SESSION_DESKTOP`, `XDG_CURRENT_DESKTOP`). Then
   it quits, and greetd starts the session.

The conversation is `login.rs`: pure logic, tested without greetd. Every
request carries its login's generation. An answer that comes for someone no
longer picked is let go, so picking someone else mid-check can never start
the first person's session.

## Security

- **Privileges.** The greeter runs unprivileged as `greeter`. greetd does
  the PAM conversation as root and starts the session.
- **The password** lives only in the field and in the one message to
  greetd. It's zeroed once sent, as is every copy the greeter made. It's
  never logged or shown (the field is secure). PAM's lockout (faillock),
  where configured, applies as it does everywhere.
- **What it runs.** It runs only the commands in session entries from
  root-owned directories. On NixOS these are the store paths in
  `/etc/aizome/greeter.toml`.
- **What it reads:** `/etc/passwd` and `login.defs` (accounts in
  `UID_MIN`–`UID_MAX` with a login shell, and the TV account's record,
  `/var/lib/aizome/tv-account.toml`), the game controllers' event devices
  (logind gives the person at the login screen them), AccountsService's pictures and
  public display scales, and
  its own state, `/var/lib/aizome-greeter/state.toml` (mode 0700, the
  greeter's) and, when an LG webOS TV has been paired in Chanoma, its
  private copy `/var/lib/aizome-greeter/lg-tv.json` (mode 0600, written
  by the unprivileged socket-activated `aizome-greeter-tv.service` only
  for root, the TV account, or `wheel` administrators). Nothing in
  people's homes is read.
- **What it can do.** Power actions go to logind through `systemctl`, and
  polkit lets the person at the login screen take them.

## Configuration

On NixOS, `programs.aizome.greeter.enable = true` (with
`programs.aizome.enable`) sets up greetd and writes
`/etc/aizome/greeter.toml`.

greetd starts the greeter as `/run/current-system/sw/bin/aizome-greeter`,
not by its store path. Sekka starts Tatami the same way. The greeter's own
configuration names the compositor by store path, and the greeter reads it
each time it starts. So an Aizome update leaves greetd's configuration and
unit unchanged and applies live, and the next login screen is the new one.
By store path, every update would change greetd's configuration, and
updaters stage a display manager change for the next start.

The package installs the `org.aizome.DisplayScales` AccountsService extension.
It lets each person publish their own display identities and scales; changing
another person's requires administrator authorization. The greeter reads only
that public preference, so it works with homes that are private or encrypted.
Modes, display enablement, commands and other personal settings are not copied.
Explicit output rules in `compositor_settings` take precedence. Missing or
invalid preferences leave the greeter's configuration in effect. After updating,
the scales become available once the new Aizome shell has run in the session.

Its keys:

| Key | Default | |
|---|---|---|
| `sessions` | the system's `wayland-sessions` and `xsessions` | session directories, in order |
| `hidden_sessions` | none | session ids not to offer |
| `default_session` | `services.displayManager.defaultSession` | for someone new |
| `x11_prefix` | `startx` with NixOS's session wrapper and logout cleanup | how X11 sessions start; empty: none offered |
| `hidden_users` | `services.displayManager.hiddenUsers` | |
| `user_list` | true | list people, or type the name |
| `wallpaper_night`, `wallpaper_day` | Aizome's wallpapers | |
| `wallpaper` | `auto` | `night`, `day` or `auto` |
| `power` | true | the power menu |
| `controllers` | true | a game controller works it (`programs.aizome.greeter.controllers`) |
| `cec` | true | HDMI-CEC wake, input switch, and TV remote navigation (`programs.aizome.greeter.cec`) |
| `webos` | true | wake a paired LG webOS TV and switch its HDMI input over LAN (`programs.aizome.greeter.webos`) |
| `webos_config` | `/var/lib/aizome-greeter/lg-tv.json` | private LG TV target synced from Chanoma |
| `controller_database` | SDL's, from nixpkgs | for controllers whose drivers name their buttons their own way |
| `tv_session` | `aizome-chanoma-session` | the TV account's session |
| `compositor`, `compositor_settings` | Aizome's, with the system's keyboard layout | |

On NixOS, the X11 session wrapper imports the display environment and starts
the graphical session target for desktops such as Xfce. Logging out stops
that target and its portals, even if the user's service manager stays alive.
The `greeter-x11` VM check covers Xfce followed by an Aizome login.

`services.displayManager.autoLogin` becomes greetd's initial session,
`aizome-greeter --session ID`. It starts the default session at boot with
the environment the greeter would give it, without showing the greeter.
greetd starts it once, on its first run since boot (its run file,
`/run/greetd.run`). When it can't start (the account is gone, expired, or
has to set a password first), greetd exits with status 1 before noting that
run. The module's unit then marks the run file whenever greetd stops and
starts greetd again after that exit, so the login screen comes up instead;
after a logout, or when the greeter dies, the login screen comes back and
nobody is logged in again. That holds for an initial session set as
greetd's own (`services.greetd.settings.initial_session`) too. With an
initial session the unit also stops after five starts in three minutes: a
greeter that can't start leaves it failed, and a text console usable,
instead of being started without end. The keyring isn't unlocked by an
automatic login: the first program that wants a saved password asks for the
password then.
AccountsService's automatic-login flag only reaches GDM, so on Sekka the
setting is `calamares.autoLogin`, which Settei's Users & Groups proposes in
Yukimi (see [apps.md](apps.md)). If the configuration has the TV account log
in by itself, it's Chanoma's session that starts; Settei's choice doesn't offer
that account, because Yukimi leaves out an account whose shell is nologin.

On Sekka, `calamares.loginScreen` (`auto`) picks Aizome's login screen
whenever Aizome is chosen, listing each chosen desktop once. The exception
is GNOME, which locks its screen only under GDM, so GDM stays its login
screen. Setting `"aizome"` takes Aizome's anyway, and GNOME sessions then
have no lock screen.

To look at it inside a session: `aizome-greeter --nested --demo`. `--demo`
stands in for greetd and takes anyone, with the password `aizome`.

## Checks

- `cargo test -p aizome-greeter` covers:
  - greetd's framing and messages;
  - desktop entries and `Exec` quoting;
  - the people and `login.defs`;
  - the configuration and what's remembered;
  - choosing whose display scales to use (the scale filtering is tested by
    `cargo test -p aizome-config`, and D-Bus access by
    `cargo test -p aizome-sys --test display_scales`);
  - the conversation: a wrong password, several questions, cancelling, and
    late answers;
  - the screens, headless, with pictures in `target/greeter-shots/`;
  - a controller: nothing until pressed, the first press doing nothing
    else, choosing and typing a password on the keyboard, a key typed or the
    pointer putting it away, the panel about controllers from the corner
    button and Home, the power menu; the TV account starting only when
    asked, its session Chanoma's, and its PIN pressed on the PIN pad.
- `nix build .#aizome-checks.greeter` runs the VM test: two people,
  and Aizome, sway and xterm's X11 session, typed at as a person would. It
  checks:
  - the list and the session menu;
  - a wrong password, then the right one, which starts Aizome and unlocks
    the keyring;
  - logging out and back, remembered;
  - saved display scales shared through AccountsService and used at the next
    login screen, with private homes and per-user isolation;
  - Bob in sway, then in X11;
  - the power menu.
- `nix build .#aizome-checks.tv` runs a virtual controller alone through
  the login screen: untouched, it changes nothing; it types Alice's
  password on the on-screen keyboard and her desktop starts, with a user
  service every login starts; Settings' helper makes the TV account with
  a PIN, which the controller presses on the PIN pad; the TV account's
  session is Chanoma alone (no shell), the compositor knowing the
  keyboard before anything is pressed (the lid would be known the same
  way), its systemd with the session bus and sound but that service
  masked, set up for the first time by the controller and in kids' mode; *Log Out* ends it, and the login screen
  comes back.
