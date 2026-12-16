//! Aizome's login screen (`docs/greeter.md`): a greetd greeter that runs on
//! Aizome's own compositor and looks like Aizome's lock screen, offering
//! every session installed. A game controller works it too ([`pads`]), and
//! the TV account opens Chanoma's session (`aizome_sys::tv`).

pub mod app;
pub mod clock;
pub mod compositor;
pub mod config;
pub mod displays;
pub mod greetd;
pub mod login;
pub mod pads;
pub mod sessions;
pub mod sofa;
pub mod users;
pub mod view;
pub mod webos_sync;

pub const USAGE: &str = "\
usage: aizome-greeter [--config PATH] [--nested] [--demo] [--no-cec] [--no-webos] | --session ID | --serve-tv-config

Aizome's login screen, run by greetd as its greeter. It starts Aizome's
compositor for itself (without the shell) and stops it on the way out.

  --config PATH      the configuration (default /etc/aizome/greeter.toml)
  --nested           show in the current Wayland session instead of starting
                     a compositor (to look at it)
  --demo             pretend to be greetd: anyone, with the password aizome
  --no-cec           don't open HDMI-CEC (/dev/cec*) adapters
  --no-webos         disable LG webOS LAN wake and input switching
  --session ID       start session ID at once (what logging in by itself runs)
  --serve-tv-config  socket-activated helper for aizome-greeter-tv.socket
";
