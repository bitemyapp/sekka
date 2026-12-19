# Q0 — prepare and inventory

1. Inspect current worktree, remote `main`, open relevant PRs, live QEMU/build
   processes and public `https://downloads.sekka.computer/nightly/builds.json`.
   Continue confirmed live handles; do not restart a build because a tool's
   observation timed out. Preserve other people's working changes in an
   isolated topic worktree.
2. Pin a clean source commit and all inputs. Aizome and its toolkit, Sukumo,
   are Sekka source (`desktop/aizome`); read `flake.lock` for the external
   inputs. Build with
   `nix build .#iso --no-update-lock-file --out-link result-iso`. Store the
   build log and resulting store path. Do not change dependencies mid-run.
   Catalog entries with `"preload": false` in
   `installer/genkan/rust/src/applications.json` (currently Uta, Antigravity
   and Discord Phoenix) are not on the media: Genkan downloads them, or
   compiles them in the live session's RAM-backed store when no cache has that
   exact build. Antigravity's two packages are unfree, so Sekka's cache never
   has them: they come from cache.numtide.com, about 0.9 GiB unpacked. Discord
   Phoenix is also unfree and non-redistributable: installing it fetches
   Discord's ~305 MiB Linux x64 archive directly and wraps it locally. Before
   qualifying,
   confirm cache.sekka.computer serves the candidate revision's Uta and its
   source; each line must end in 200:

   ```sh
   for attr in uta uta.source; do
     p=$(nix eval --raw --no-update-lock-file ".#$attr.outPath"); h=${p#/nix/store/}
     curl -s -o /dev/null -w "$attr %{http_code}\n" "https://cache.sekka.computer/${h%%-*}.narinfo"
   done
   ```

   Ask curl, not Nix, which remembers a miss for an hour. On a 404, wait for
   the cache workflow to finish for that revision of `main`, or publish it as
   DEVELOPERS.md describes, and check again; don't qualify against a cache that
   lacks it.
3. Hash the single ISO with `sha256sum`, record `stat` size and lock hash, and
   verify public metadata when testing a download. A locally reconstructed
   image is not evidence about public bytes until its hash matches.
4. Inspect KVM access, RAM, disk space and existing workloads. A full catalog
   needs an ample disposable disk (at least 100 GiB is a practical starting
   point), 8–16 GiB guest RAM and 4–8 cores. Record actual values; test lower
   advertised memory separately. Leave enough resources for the host and other
   agents. Do not clean unrelated caches or kill unrelated VMs.
5. Build `.#tools` and `.#vm-fixture` separately. Read the current
   `respin-tools qemu-test --help`, `rust/src/vm.rs` and `rust/src/gui_input.rs`.
   Existing fixtures are supplemental; inspect their desktop list and bypasses
   before counting coverage. They may lag Aizome or silently exercise Plasma.
   Before running component fixtures, read [isolation and provenance](component-tests.md).
6. Expand the feature ledger from Sekka's `desktop/aizome/docs/apps.md`,
   `desktop/aizome/docs/shell.md`, Aizome's settings source and app/menu
   entrypoints, and
   `desktop/tatami/README.md`, `tool/src/main.rs`, `config/hypr/hyprland.lua`,
   `config/elephant/menus/`, and first-party `.desktop` files. Add newly shipped
   functionality even if this skill's examples omit it. Record inventories as
   evidence, including every offered session, app, setting and shortcut.
7. Record public releases and every object in the R2 nightly prefix, including
   orphaned builds absent from the index. Test each retained downloadable ISO;
   an older image does not inherit the newest image's results.
