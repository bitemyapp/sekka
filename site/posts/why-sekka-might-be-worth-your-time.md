+++
title = "Why Sekka might be worth your time"
date = 2026-11-30
description = "Who I made Sekka for, what it gives you, and what Sekka asks of you."
tags = ["Sekka", "NixOS"]
draft = false
+++

I'm Chris Allen. I maintain Sekka, a Linux distro built on NixOS, and Aizome, the desktop I built for it. By the time I started Sekka I'd used Nix on and off for more than fifteen years. I still preferred Ubuntu LTS, Docker, and Bazel for my own work.

What finally sold me on NixOS was trying to keep my patches working on Ubuntu and Arch. I wanted something like [BSD ports](https://en.wikipedia.org/wiki/FreeBSD_Ports). If I fix a bug in a package, I want to rebuild it and keep using my version. Anyone running my distro ought to be able to do the same with one of my packages.

I looked at Guix too, but it didn't have enough packages for me. I used to write Haskell and these days I write Rust. I don't have much interest in picking up Scheme. I don't especially love the Nix language either, but the packages I need are there, and I can write a flake for anything that's missing.

I started on what became Sekka at the beginning of October 2026 because I wanted to use the Determinate Nix flavor of Nix as my NixOS install but they only had a minimal installer, not a graphical installer, so I started by making my own graphical installer ISO for Determinate Nix + NixOS. Then I wasn't happy with Calamares, NixOS's official graphical installer, so I [forked it](https://github.com/bitemyapp/calamares) and wrote Genkan inside the fork: a new graphical installer in Rust and GTK that was targeted at NixOS rather than being a generic framework for graphical installers. (Genkan has since become an Aizome app.) I shared my work with one of the Determinate Nix people and he suggested I make a Hyprland spin akin to Omarchy's. So I did and I made [Tatami](https://sekka.computer/tatami/) which is functionally very similar to Omarchy Quattro's Hyprland stack. However, I don't care for Quickshell for a number of reasons, so Tatami draws its bar, launcher, notifications and lock screen with Waybar, Walker, Mako, SwayOSD and hyprlock, and I replaced Omarchy's Bash scripts with Rust, partly for efficiency, partly for correctness/reliability. For efficiency those scripts became one busybox-style Rust binary, `tatami`, and that made it so that each individual widget uses a few hundred KiBs of memory. I put some real love into the display settings and networking apps in particular, which I wrote in Rust and GTK.

I wrote [Yukimi](https://sekka.computer/yukimi/), Sekka's graphical package manager, while I was building Tatami. I despise the Nix CLI. I'll put up with it when I'm working on Sekka, but I wanted to be able to use my own distro day to day without having to remember a Nix command.

I'm not really a tiling window manager guy at heart. I prefer a traditional full stack desktop environment that accommodates hybrid/optional tiling which can be controlled via keyboard shortcuts. This is how I used GNOME and macOS in the past. On macOS I use [SizeUp](https://www.irradiatedsoftware.com/sizeup/). Shortly before starting Sekka I had been doing some research on porting native macOS apps written in Rust to Linux in the form of [Sidestep](https://github.com/bitemyapp/sidestep). Part of the motivation was not having to maintain two versions of the same app, part of the motivation was that Qt and GTK aren't really efficient or powerful enough for what I want. So I started on [Aizome](https://aizome.computer/), the desktop environment, and its GUI toolkit, Sukumo (with the aizome-kit widget kit on top), a couple of weeks after I started building Sekka. [Here's an example of some typical aizome-kit code in Aizome's notes app](https://github.com/bitemyapp/sekka/blob/d491f91622096ff6401814f399ddeaa9e2907eb7/desktop/aizome/apps/fusen/src/app.rs#L739). I knew it was possible to make a zero-compromise GUI toolkit for Linux that was kinder to device battery life, snappier, and used less memory than the alternatives. [So I did.](https://aizome.computer/performance/)

If you trust Sekka, you're trusting [me](https://bitemyapp.com). You can always take your toys and go home, fork Sekka, and do your own thing.

If nothing else, I'm committed to Sekka as an end-user and a working professional. It's the only Linux distribution I use now including on my build boxes and I'm not planning to use anything else. Same deal for Aizome. It's all I use. If I run into a limitation or bug, I fix it immediately. I move as quickly as I can when a user runs into a limitation or bug and I am committed to being responsive and helpful to Sekka's users. We all benefit if we help each other. To me that is the point of free and open source software.

FWIW, the fix for that [Linux kernel TCP RCE](https://nvd.nist.gov/vuln/detail/CVE-2026-98432) went out to Sekka users on October 15th, five days after I created the Sekka repository and the same day the CVE was published. Sekka's nightly picked up kernel 7.2.10 within a day of NixOS's unstable branch getting it, while I was still getting the upstream package refresh CI automation stood up.

## If you bounced off NixOS

NixOS makes a promise that's hard to find elsewhere, save Guix perhaps: updates are atomic, and you can still change any package on the system. Fedora Silverblue, openSUSE Aeon and SteamOS update atomically too, but there changing the system itself is the exception.

NixOS builds the next version of your system while you're still running the old one. If an update goes badly, you can pick the previous version in the boot menu. In Yukimi, open History to see which packages changed, go back to an earlier generation, or check how much space you could free by deleting one.

Say you get tired of the login screen you picked in Genkan. You can switch it on Yukimi's Desktops page. That's also where you choose which desktops to install and which one starts by default. Yukimi can install software, check for updates, and show you what's taking up space in the Nix store. You can still edit the Nix files yourself.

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

- **Genkan erases the disk you choose.** Back up anything you want to keep. You'll need a separate disk if you want to keep another OS installed, since Genkan doesn't offer manual partitioning. I have two NVMe drives in my desktop. I keep Windows on the second one for games, though I've been doing all my gaming on Sekka lately. Genkan offers ext4, Btrfs with zstd compression, and XFS. I use Btrfs with zstd on my build box and ext4 on my desktop and laptop.

- **Installing needs an internet connection**, and an x86_64 PC with Secure Boot turned off. There's no official ARM image yet, but I've acquired a Snapdragon X2 Elite equipped mini PC and I will be starting on an official aarch64 release of Sekka very soon.

- **Generations aren't backups.** They return you to an earlier system, not to earlier documents. Btrfs is offered, without automatic filesystem snapshots.

- **Aizome is young.** Qt apps, and GTK 4 apps that don't ask the desktop portal, show their own file dialogs instead of Aizome's. Under an input method such as IBus or Fcitx 5, every keyboard types with the keys of the one in use when it began. Hotaru, Aizome's terminal, leaves out a few newer terminal features, such as synchronized output and the Kitty graphics protocol, so foot is installed beside it just in case. You don't have to use Aizome on Sekka but I believe the vast majority of users will be happy they did.

## Trying it

Write the [latest ISO](/download/) to a USB stick and boot from it. Try Aizome, connect to your Wi-Fi, and check that graphics, sleep and your displays work on your machine. Before we publish an ISO, we install that exact image in virtual machines, boot the installed system, log in and use the desktop.

If something doesn't work, please [open an issue](https://github.com/bitemyapp/sekka/issues) or come say hello on [Discord](https://discord.gg/sekka). There is no issue template. I'm not your dad. Just tell me what you tried and what happened so I can reproduce it and fix it.

PRs are welcome. If you're about to spend a weekend on a big change, come talk to me first. I'd hate for you to do all that work and then find out I don't want to merge it.
