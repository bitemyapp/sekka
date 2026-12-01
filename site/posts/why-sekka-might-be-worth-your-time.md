+++
title = "Why Sekka might be worth your time"
date = 2026-11-30
description = "Who I made Sekka for, what it gives you, and what Sekka asks of you."
tags = ["Sekka", "NixOS"]
draft = false
+++

Hey, my name is Chris Allen and I'm the principal author and maintainer of Sekka and Aizome. Sekka is a Linux distribution built on NixOS and Aizome is a from-scratch desktop environment and GUI toolkit for Linux. I'm a long-time professional software engineer and an even-longer-time Linux desktop user.

First but not foremost, Sekka is built on NixOS. This is a carefully considered decision and I explored alternatives. I've never been a huge fan of Nix or NixOS. I used Nix off and on for 15+ years but preferred to use Ubuntu LTS, Docker, and Bazel for the things Nix builds accomplish historically. I share my reservations about Nix here as a way to emphasize how brutally practical my priorities are. Sekka is built on NixOS both because it makes maintaining the distro more practical, sound, and secure and because it empowers Sekka's users to hack on the software themselves. I tried patching/fixing upstream packages and software in other Linux distributions (Ubuntu, Arch/Omarchy, etc.) and quickly realized that it wasn't going to be practical or maintainable unless I had a more modern version of the "[BSD ports](https://en.wikipedia.org/wiki/FreeBSD_Ports)" concept.

I needed a package management system that understands that users might modify and recompile the packages provided by the distro. I want "free and open source software" to actually _empower the user_, not merely be a licensing scheme for distributing read-only packages to end-users. The current norm of Linux desktop user disempowerment and deprioritization has obtained for far too long already. Only Nix really makes this sound and practical at the moment. I didn't go with Guix because, again, I'm strictly pragmatic about these things. There aren't nearly enough Guix packages out there and I don't really have any interest in Lisp or Scheme as a Rust user that used to use Haskell. I don't especially love the Nix language itself but it doesn't really matter for my purposes. All the software I need has a Nix package or a Nix Flake and the apps that don't can easily be turned into Flakes as needed.

I started on what became Sekka at the beginning of October 2026 because I wanted to use the Determinate Nix flavor of Nix as my NixOS install but they only had a minimal installer, not a graphical installer, so I started by making my own graphical installer ISO for Determinate Nix + NixOS. Then I wasn't happy with Calamares, NixOS's official graphical installer, so I [forked it](https://github.com/bitemyapp/calamares) and wrote Genkan inside the fork: a new graphical installer in Rust and GTK that was targeted at NixOS rather than being a generic framework for graphical installers. (Genkan has since become an Aizome app.) I shared my work with one of the Determinate Nix people and he suggested I make a Hyprland spin akin to Omarchy's. So I did and I made [Tatami](https://sekka.computer/tatami/) which is functionally very similar to Omarchy Quattro's Hyprland stack. However, I don't care for Quickshell for a number of reasons, so Tatami draws its bar, launcher, notifications and lock screen with Waybar, Walker, Mako, SwayOSD and hyprlock, and I replaced Omarchy's Bash scripts with Rust, partly for efficiency, partly for correctness/reliability. For efficiency those scripts became one busybox-style Rust binary, `tatami`, and that made it so that each individual widget uses a few hundred KiBs of memory. I put some real love into the display settings and networking apps in particular, which I wrote in Rust and GTK.

I also made a GUI package manager for NixOS while I was building Tatami, named [Yukimi](https://sekka.computer/yukimi/). The _infrastructure_ and _power_ that Nix brings to bear is useful and worth the trouble but I despise the Nix CLI ergonomics so I wanted to be able to use NixOS without ever touching the CLI as an end-user. I still have to run CLI commands occasionally for local development reasons but ordinary end-user needs shouldn't ever require it. Yukimi has accomplished this goal and it has some _really_ nice Nix-specific features as a GUI package manager including the ability to inspect and manage the Nix store as well as the ability to go back to a previous version of your OS install. This is mandatory functionality for a Linux distribution aimed at enabling users to hack on their own operating system.

I'm not really a tiling window manager guy at heart. I prefer a traditional full stack desktop environment that accommodates hybrid/optional tiling which can be controlled via keyboard shortcuts. This is how I used GNOME and macOS in the past. On macOS I use [SizeUp](https://www.irradiatedsoftware.com/sizeup/). Shortly before starting Sekka I had been doing some research on porting native macOS apps written in Rust to Linux in the form of [Sidestep](https://github.com/bitemyapp/sidestep). Part of the motivation was not having to maintain two versions of the same app, part of the motivation was that Qt and GTK aren't really efficient or powerful enough for what I want. So I started on [Aizome](https://aizome.computer/), the desktop environment, and its GUI toolkit, Sukumo (with the aizome-kit widget kit on top), a couple of weeks after I started building Sekka. [Here's an example of some typical aizome-kit code in Aizome's notes app](https://github.com/bitemyapp/sekka/blob/d491f91622096ff6401814f399ddeaa9e2907eb7/desktop/aizome/apps/fusen/src/app.rs#L739). I knew it was possible to make a zero-compromise GUI toolkit for Linux that was kinder to device battery life, snappier, and used less memory than the alternatives. [So I did.](https://aizome.computer/performance/)

If you trust Sekka, you're trusting [me](https://bitemyapp.com), but you don't have to trust me as much as you would the maintainers of a more conventional Linux distribution. You can always take your toys and go home, fork Sekka, and do your own thing. The architecture and design of the distribution combined with the power of large language models makes this a much more realistic backup option than would otherwise be the case.

If nothing else, I'm committed to Sekka as an end-user and a working professional. It's the only Linux distribution I use now including on my build boxes and I'm not planning to use anything else. Same deal for Aizome. It's all I use. If I run into a limitation or bug, I fix it immediately. I move as quickly as I can when a user runs into a limitation or bug and I am committed to being responsive and helpful to Sekka's users. We all benefit if we help each other. To me that is the point of free and open source software.

FWIW, the fix for that [Linux kernel TCP RCE](https://nvd.nist.gov/vuln/detail/CVE-2026-98432) went out to Sekka users on October 15th, five days after I created the Sekka repository and the same day the CVE was published. Sekka's nightly picked up kernel 7.2.10 within a day of NixOS's unstable branch getting it, while I was still getting the upstream package refresh CI automation stood up.

## If you bounced off NixOS

NixOS makes a promise that's hard to find elsewhere, save Guix perhaps: updates are atomic, and you can still change any package on the system. Fedora Silverblue, openSUSE Aeon and SteamOS update atomically too, but there changing the system itself is the exception.

An update builds a new layer on top of the already running system so it can't leave you halfway between the two. Yesterday's system remains an option in the boot menu as well as via Yukimi's "History" menu. The price to obtain this functionality historically has been learning the Nix language in order to be able to change or configure anything of significance.

I've mitigated the extent to which users have to deal with this by making Yukimi, the GUI package manager. You can still edit the Nix configuration files just like a regular NixOS install if you want. Yukimi shows what's installed and why, finds and installs software, checks for updates, returns you to an earlier generation and frees the space old ones take. Beside each older generation, Yukimi's History shows what changed and how much space would be freed up by deleting the generation. Yukimi makes it easy to change which desktop environments and window managers you have installed, which one starts by default and your login screen/greeter. Genkan, the graphical installer for Sekka, handles these decisions during the install but Yukimi makes it easy to change these things within the installed system.

It's worth bearing in mind that a Nix/NixOS generation (think "snapshot") is an earlier version of the operating system and not earlier documents or personal data. Going to a previous generation undoes the package changes but it will not bring back a deleted file.

## If you'd rather not babysit updates

You can use Yukimi or run `sekka-update` to update your system. Sekka puts users on the [`nightly`](https://github.com/bitemyapp/sekka/tree/nightly) branch by default. Yukimi makes it easy to change what branch you're tracking in case you want to test a GitHub PR fixing a bug easily or if you want to track [`main`](https://github.com/bitemyapp/sekka/tree/main) to help us canary-test incoming changes. Sekka is decidedly a rolling-release Linux distribution but `nightly` is how I mitigate the downsides of continuous package changes on end-users. Updates, including upstream package updates, do not get released to `nightly` unless every check in Sekka's flake passes, along with the ISO's own checks. (Aizome's own VM tests run separately, on each change to `main`.) The nightly build runs every day at 0417 US Central time but I will kick it off manually after validating important bug fixes or security updates. This seems like a simple and small thing to do but it has actually filtered most of the upstream breakage before it reached Sekka's users. For a number of reasons, I would rather find ways to make `nightly` as absolutely reliable as possible before I contemplate adding a `stable` release channel. I may reconsider this if `stable` is something potential corporate sponsors require.

Another reason for `nightly` is that I am trying _very_ hard to prevent end-users having to recompile any unmodified packages locally. Part of what `nightly`'s CI job accomplishes is that it caches the compiled binary packages in Sekka's cache bucket hosted on Cloudflare's R2 storage service. For example, the upstream [Numtide flake for Codex TUI](https://github.com/numtide/llm-agents.nix) sometimes gets updated before the upstream cache has the binary. When that happens, you end up recompiling the Codex TUI app from scratch and that takes _a while_ because they've [katamari'd](https://en.wikipedia.org/wiki/Katamari_Damacy) like 2000 crate dependencies into that project. The one necessary exception to this is NVIDIA's driver, which is built for your kernel in a few minutes when either the kernel or the NVIDIA driver has changed.

If space runs short, Yukimi stops before the disk fills up and changes nothing. It never restarts your computer or signs you out by itself: when a restart is needed, it says so once, with a button for when you're ready. Once the update is prepared you can close Yukimi, and the computer starts the new system the next time it boots. I've tuned a suite of package-aware heuristics in Yukimi so that it accurately understands when an update would have to non-trivially recompile an upstream package, when an update can be activated in-place immediately, when an update requires logging out and back in, or when an update requires a complete restart. Users shouldn't have to figure all of this out themselves over and over individually. The distro and app maintainer should care enough to build software that tells the users what they need to know to begin with.

If you'd rather have changes as soon as they're merged, turn on **Early updates** which is a convenience for tracking `main`. Anything the binary cache doesn't have yet will build on your computer. You can use `sekka-update --nightly` or Yukimi's branch tracking functionality to go back to the `nightly` release channel. I don't yet have support for tracking a forked repository in Yukimi but it's something you can do in the Nix configuration directly if you want. I'm not opposed to adding that functionality, but nobody has needed it yet.

## If you already run NixOS

You don't have to install Sekka to use its parts. Aizome, Tatami and Yukimi each come as a module in Sekka's flake:

```nix
{
  inputs.sekka.url = "git+https://github.com/bitemyapp/sekka?ref=nightly&shallow=1";
  outputs = { nixpkgs, sekka, ... }: {
    nixosConfigurations.example = nixpkgs.lib.nixosSystem {
      modules = [
        sekka.nixosModules.aizome
        { programs.aizome.enable = true; }
      ];
    };
  };
}
```

Then pick Aizome on the login screen. `sekka.nixosModules.tatami` with `programs.tatami.enable`, and `sekka.nixosModules.yukimi` with
`programs.yukimi.enable`, work the same way. The modules don't set up Sekka's binary cache, so add it yourself, as [aizome.computer shows](https://aizome.computer/install/), to download Sekka's packages rather than build them.

_Warning:_ Aizome's own VM tests build NixOS machines with just this module, but I haven't tried it on a NixOS install of my own and I don't know that anyone else has either. Everyone's been happy to use Sekka directly so far, so this is my best-effort attempt at offering guidance on how vanilla NixOS users could try different parts of Sekka out for themselves. The friction entailed will likely depend on how heavily modified your own vanilla NixOS install is. If you've tried this please tell me how it went and about any problems you ran into so that I can correct the documentation/advice!

## If you're coming from a Mac

[Aizome's command key is ❖ (Super), and it works the way ⌘ does](https://aizome.computer/desktop/#keyboard): ❖C, ❖V and ❖Z copy, paste and undo in every app, and Ctrl+C in a terminal stays an interrupt. When you install, Genkan (the GUI installer) asks you to press the key just left of your space bar. On a Mac keyboard that's already the command key, and nothing changes. On most PC keyboards it's Alt, and Genkan recommends swapping left Alt and Super so the command key sits under your thumb next to the space bar, while right Alt stays for accents. Keyboards you plug in later can each keep their own arrangement.

One menu bar at the top shows the focused app's menus, and ❖Space opens a palette of every command in them with each one's shortcut beside it, so you need the palette less as you go. Close a laptop's lid with a display attached and the built-in screen turns off and its Desk moves to the other display. Open the lid and it comes back where it was.

## If you're coming from Omarchy

Tatami takes Omarchy's ideas (Hyprland with a compact bar, a searchable launcher and menus, all driven from the keyboard) and adapts them to NixOS. With Aizome installed, your terminals open in fish set up as Omarchy sets it up: its Starship prompt, vi keys, `ls` as eza, a `cd` that falls back to zoxide, and fzf searches of your history, files and Git. Without Aizome they open in bash, as in Omarchy, and Yukimi's Desktops page can turn fish on.

Some things don't carry over. NixOS and Sekka do Arch's package management, Limine and snapper their own way, and a few of Omarchy's shell shortcuts call tools we don't install or integrate by default, such as tmux, ImageMagick or ffmpeg. The [Tatami page](/tatami/) lists what else it leaves out. In return you get a system you can roll back from the boot menu, Yukimi, and Aizome or any other desktop beside Tatami at login. I don't dogfood Tatami any more but I believe a couple of users still use Tatami as a daily driver so I'm keeping it maintained. Most of us use [Aizome](https://aizome.computer) but I'm happy to improve Tatami and fix any issues people run into for the folks that prefer an Omarchy-flavored Hyprland setup.

## If your computer is small, or virtual

Aizome's apps draw on the processor, only where something changed, and an idle Aizome desktop draws a few frames a minute. That makes it light where there's no graphics card worth the name. In a virtual machine with 2 CPUs, 4 GiB of RAM and no 3D acceleration, the whole Aizome desktop used 221 MiB more than the same system with no desktop, against 567 MiB more for GNOME and 875 MiB more for Plasma, as Sekka sets them up. Aizome's apps put their window on screen in about 19 ms, where GNOME's and KDE's took 66–201 ms.

Part of the memory gap is services that come with how each desktop is set up rather than with the desktop itself, such as KDE's mail and calendar store. [Aizome's performance page](https://aizome.computer/performance/) has the measurements, how to repeat them, and the dimensions Aizome loses on.

## If you write code with AI agents

Sekka anticipates, but doesn't require, that you will be running coding agents, and builds, alongside everything else. Codex, Claude Code, OpenCode and oh-my-pi, and the official ChatGPT and Claude desktop apps, are included in Yukimi's recommended package catalog, and they download from a binary cache rather than compiling from scratch. While an agent works, the desktop environment stays responsive, and the builds and tests the agents start move to a low-priority group of their own, so neither the agent nor your desktop stalls during a long compile.

## What it asks of you

Sekka isn't for everyone _yet_ and it's better to know that before you start. However, Sekka "just works" far better than you'd guess and better than the vast majority of Linux distributions already. Aizome in particular is exceedingly pleasant to use.

- **It takes a whole disk.** Genkan erases the disk you choose. It won't share a disk with another operating system: there's no dual booting from one disk and no manual partitioning, so keep your files elsewhere. This is for simplicity and reliability. Another operating system on a disk of its own is fine: I have two NVMe SSDs in my main desktop and I use Windows on the other disk for gaming although at this point I haven't booted into that Windows install in a while because I've been doing all my gaming on Sekka of late. Currently you are given a choice of ext4, Btrfs with zstd compression, or XFS for your root partition. I use Btrfs with zstd compression on my build box and ext4 on my main desktop and laptop at the moment.

- **Installing needs an internet connection**, and an x86_64 PC with Secure Boot turned off. There's no official ARM image yet, but I've acquired a Snapdragon X2 Elite equipped mini PC and I will be starting on an official aarch64 release of Sekka very soon.

- **Generations aren't backups.** They return you to an earlier system, not to earlier documents. Btrfs is offered, without automatic filesystem snapshots.

- **Aizome is young.** Qt apps, and GTK 4 apps that don't ask the desktop portal, show their own file dialogs instead of Aizome's. Under an input method such as IBus or Fcitx 5, every keyboard types with the keys of the one in use when it began. Hotaru, Aizome's terminal, leaves out a few newer terminal features, such as synchronized output and the Kitty graphics protocol, so foot is installed beside it just in case. You don't have to use Aizome on Sekka but I believe the vast majority of users will be happy they did.

## Trying it

You don't have to install Sekka to find out. Write the [latest ISO](/download/) to a USB stick and start from it: Aizome runs from the stick as it will once installed, so you can check your Wi-Fi, graphics, sleep and displays first. Each ISO is published only after that exact image has been installed, booted, logged into and used in virtual machines. Our testing of Sekka and Aizome, both conventional automated tests and testing by AI agents, is _extensive_.

If something doesn't work, please [open an issue](https://github.com/bitemyapp/sekka/issues) with what you tried and what happened, or come and say hello on [Discord](https://discord.gg/sekka). There is no issue template. I'm not your dad and I don't maintain an OSS project so that I can condescend to random users. Just try to write something detailed and complete enough that I can repro the issue and fix it. Feel free to PR fixes and changes but talk to me before plowing a bunch of effort into something more complicated. I don't want anyone to become unhappy because a large contribution wasn't aligned with the project's direction.
