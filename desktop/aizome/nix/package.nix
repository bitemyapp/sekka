# Aizome: the compositor, the shell, aizomectl and the apps, from one
# checkout of the workspace.
#
# The workspace depends on the shared Yukimi backend by path, so the
# source here is a directory retaining Sekka's desktop/aizome and
# apps/yukimi paths. Sukumo, the toolkit, is inside desktop/aizome. Only
# Aizome, Sukumo and the shared Yukimi backend are copied; unrelated Sekka
# components stay outside this source.
#
# Two builds: the compositor with `release` (its core and logic are Rust
# dylibs, which can't take part in LTO; docs/reload.md), everything else
# with `release-lto`. The compositor build is one a developer can repeat
# from their own checkout (`aizome-dev`): same packages built together,
# same profile, target, flags and toolchain, recorded in
# share/aizome/build-env.json, so the logic library they build loads
# into the session this package runs.
#
# Third-party crates compile first, in `dependencies`, with the same
# commands over the workspace's stubs (workspace.nix): an edit to Aizome
# compiles Aizome's crates alone. Yukimi's app is a package of its own
# (yukimi.nix), which this one links.
{
  lib,
  stdenv,
  rustPlatform,
  runCommand,
  pkg-config,
  makeWrapper,
  ncurses,
  jq,
  zstd,
  wayland,
  libxkbcommon,
  libinput,
  udev,
  seatd,
  libdrm,
  libgbm,
  libglvnd,
  mesa,
  pixman,
  fontconfig,
  freetype,
  dbus,
  libpulseaudio,
  libsecret,
  ffmpeg,
  pipewire,
  pam,
  systemd,
  util-linux,
  cmake,
  clippy,
  shaderc,
  openblas,
  vulkan-headers,
  vulkan-loader,
  src,
  yukimiSrc,
  hotaruSrc,
  ghosttyLicense,
  uucodeLicense,
  unicodeLicense,
  fonts,
  hotaruFonts,
  makeFontsConf,
  noto-fonts-cjk-sans,
  tzdata,
  workspace,
  yukimi,
  sdl_gamecontrollerdb,
  version ? "0.1.0",
  rev ? null,
}:
let
  source = runCommand "aizome-source" { } ''
    mkdir -p $out/desktop $out/apps
    cp -r ${src} $out/desktop/aizome
    cp -r ${yukimiSrc} $out/apps/yukimi
    cp -r ${hotaruSrc} $out/apps/hotaru
  '';
  # Libraries opened at run time with dlopen rather than linked: EGL and
  # GLES through libglvnd (the drivers come from /run/opengl-driver),
  # fontconfig for the text engine (and for the fonts Shiori's worker finds
  # for documents: apps/shiori/src/fonts.rs), and xkbcommon for smithay's
  # keymaps.
  runtimeLibs = [
    libglvnd
    libpulseaudio
    libsecret
    fontconfig
    libxkbcommon
    wayland
  ];
  target = stdenv.hostPlatform.rust.rustcTarget;
  inherit (rustPlatform.rust) rustc cargo;
  # A store path written so the package doesn't keep it alive (Nix finds
  # references by their hash): its two halves, for aizome-dev to join.
  split =
    path:
    let
      p = toString path;
      at = builtins.stringLength builtins.storeDir + 17;
    in
    [
      (builtins.substring 0 at p)
      (builtins.substring at (builtins.stringLength p) p)
    ];
  buildEnv = builtins.toJSON {
    inherit target version;
    profile = "release";
    # Built together, so Cargo resolves the core's dependencies' features
    # the same way (another set changes the core's symbols).
    packages = [
      "aizome-comp"
      "aizome-comp-logic"
    ];
    rustc_store_path = split rustc;
    cargo_store_path = split cargo;
    rustc_version = rustc.version;
    source_rev = rev;
  };
  # Yukimi's headless interactions and rendering run without a desktop.
  # Hako's show-in-folder service answers on a private bus of its own.
  # Headless session isolation uses pixman and command stand-ins; login,
  # GPU and other D-Bus coverage remain in the component VMs.
  # The dependency build compiles what the same tests need (their library
  # targets stand for the rest).
  testEnvironment = ''
    export AIZOME_FONT_DIR=${fonts}
    export HOTARU_FONT_DIR=${hotaruFonts}
    # Tests run before postFixup adds the libraries opened with dlopen.
    export LD_LIBRARY_PATH=${lib.makeLibraryPath runtimeLibs}
    # The brand's Japanese glyphs use the same fallback as the desktops.
    # A sandbox has no system font directories of its own.
    export FONTCONFIG_FILE=${
      makeFontsConf {
        fontDirectories = [
          fonts
          noto-fonts-cjk-sans
        ];
      }
    }
    export TZDIR=${tzdata}/share/zoneinfo
  '';
  test = "cargo test --offline --target ${target} --profile release-lto";
  # The crates with a doctest that must not compile, whose error codes the
  # package's check verifies (nix/checked-doctests.sh). Each is tested on
  # its own, so the dependency build compiles what each one's tests need on
  # its own too. The check stops if this list and the source disagree.
  # Tansu's unit and integration tests run on their own as well, on what
  # the dependency build compiles for it as one of these.
  doctested = [
    "aizome-hako"
    "aizome-hotaru"
    "aizome-kit"
    "aizome-media"
    "aizome-sys"
    "aizome-tansu"
    "aizome-typestate"
  ];

  # Prime Clippy's dependency metadata in the dependency build as well:
  # the package must still compile only first-party code after restoring it.
  # Lint production libraries/binaries. Clippy emits lib<test>.rmeta for
  # integration targets, which are not dependencies and would confuse the
  # cache guard; the normal test commands below still run those targets.
  stateMachineLint = ''
    ${cargo}/bin/cargo clippy --offline --locked --target ${target} --release --lib --bins \
      -p aizome-hako -p aizome-tansu -p aizome-sys -- -A clippy::all
  '';

  # Everything the build's commands see, the same for the dependency build
  # and the package's: any difference would make Cargo compile the
  # dependencies again.
  common = {
    inherit version;
    sourceRoot = "aizome-source/desktop/aizome";
    cargoDeps = workspace.vendor;
    preBuild = workspace.sameEnvironment;

    nativeBuildInputs = [
      pkg-config
      clippy
      makeWrapper
      ncurses
      jq
      zstd
      rustPlatform.bindgenHook
      # Koe's whisper.cpp (built by whisper-rs-sys through CMake) and its
      # Vulkan shaders.
      cmake
      shaderc
    ];
    buildInputs = [
      wayland
      libxkbcommon
      libinput
      udev
      seatd
      libdrm
      libgbm
      libglvnd
      mesa
      pixman
      fontconfig
      freetype
      dbus
      pam
      libpulseaudio
      libsecret
      # aizome-media: FFmpeg (mpv's) and PipeWire.
      ffmpeg
      pipewire
      openblas
      vulkan-headers
      vulkan-loader
    ];

    # Koe's recognition: whisper.cpp with OpenBLAS, which picks kernels for
    # the processor at run time while the rest stays portable (no -march),
    # and Vulkan for any vendor's GPU (whisper.cpp uses the processor where
    # none starts). whisper-rs-sys passes GGML_* to CMake, which Cargo runs:
    # this isn't a CMake project.
    dontUseCmakeConfigure = true;
    BLAS_INCLUDE_DIRS = "${lib.getDev openblas}/include";
    OPENBLAS_PATH = "${lib.getLib openblas}";
    GGML_NATIVE = "OFF";
    GGML_AVX = "OFF";
    GGML_AVX2 = "OFF";
    GGML_FMA = "OFF";
    GGML_F16C = "OFF";

    postPatch = ''
      patchShebangs scripts
    '';

    buildPhase = ''
      runHook preBuild
      # Yukimi's backend keeps SQLite built in (yukimi-store's bundled
      # feature), as the dev shell builds it. nixpkgs' cargoSetupHook would
      # make libsqlite3-sys skip that build and link a system SQLite instead.
      # Unset in both builds: the dependency one compiles libsqlite3-sys.
      unset LIBSQLITE3_SYS_USE_PKG_CONFIG
      # -C prefer-dynamic for the compositor's core alone (scripts/rustc-wrapper).
      export RUSTC_WRAPPER=$PWD/scripts/rustc-wrapper
      flags=(--target ${target} --offline)
      # Plain cargo for the compositor: nixpkgs' cargo-auditable wrapper is a
      # RUSTC_WORKSPACE_WRAPPER, whose path Cargo hashes into every workspace
      # crate's symbols, and a logic built from a checkout couldn't match.
      ${cargo}/bin/cargo build -j "$NIX_BUILD_CORES" "''${flags[@]}" --release -p aizome-comp -p aizome-comp-logic
      # ggml's shader generator starts a thread per shader variant (over a
      # thousand), each with a stack the size of the soft limit: under
      # nix-daemon's 64 MiB its glslc forks fail on a loaded machine, and the
      # missing shaders only show as undefined symbols when Koe links.
      ulimit -Ss 8192
      # Two dozen applications linked with thin LTO are most of this build,
      # and they link as wide as Cargo's jobs let them: 64 jobs where CI's
      # Nix gives 16 halve it (DEVELOPERS.md). Jobs change only how much runs
      # at once, not what Cargo builds; never more than the machine has.
      jobs=$((NIX_BUILD_CORES > 64 ? NIX_BUILD_CORES : 64))
      jobs=$((jobs > $(nproc) ? $(nproc) : jobs))
      cargo build -j "$jobs" "''${flags[@]}" --profile release-lto --workspace \
        --exclude aizome-comp --exclude aizome-comp-core --exclude aizome-comp-logic \
        --exclude aizome-yukimi \
        --features aizome-koe/openblas,aizome-koe/vulkan
      runHook postBuild
    '';

    doCheck = true;
    nativeCheckInputs = [ dbus ];
  };

  dependencies = rustPlatform.buildRustPackage (
    common
    // {
      pname = "aizome-dependencies";
      src = workspace.stubs;
      checkPhase = ''
        runHook preCheck
        ${testEnvironment}
        ${stateMachineLint}
        ${test} --no-run -p aizome-kit --lib
        ${test} --no-run -p aizome-sys -p aizome-shell -p aizome-hako --lib
        ${test} --no-run -p aizome-chanoma --lib
        ${test} --no-run -p aizome-gamepad -p aizome-sofa -p aizome-greeter --lib
        ${cargo}/bin/cargo test --offline --target ${target} --release --no-run -p aizome-comp-process-tests --lib
        ${lib.concatMapStringsSep "\n        " (package: "${test} --no-run -p ${package} --lib") doctested}
        runHook postCheck
      '';
      installPhase = workspace.saveTarget;
      dontFixup = true;
    }
  );
in
rustPlatform.buildRustPackage (
  common
  // {
    pname = "aizome";
    src = source;
    # Chanoma, the television, only where it's turned on
    # (programs.aizome.chanoma).
    outputs = [
      "out"
      "chanoma"
    ];

    preBuild = workspace.sameEnvironment + workspace.restoreTarget dependencies;
    # Only Aizome's own crates may compile here (workspace.nix).
    postBuild = workspace.onlyFirstParty;
    postCheck = workspace.onlyFirstParty;

    checkPhase = ''
      runHook preCheck
      ${testEnvironment}
      source ${../../../nix/checked-state-matches.sh}
      ${stateMachineLint}
      # The compositor this package installs, as built above: its process
      # tests need only the IPC client, so nothing rebuilds the core with
      # aizome-comp's test dependencies. Exercise the socket fixture with a
      # TMPDIR longer than sockaddr_un: runtime sockets must use their own
      # short directory.
      sessionTestTmp="$TMPDIR/session-environment-long-temporary-directory/session-environment-long-temporary-directory/session-environment-long-temporary-directory"
      mkdir -p "$sessionTestTmp"
      TMPDIR="$sessionTestTmp" AIZOME_TEST_COMPOSITOR="$PWD/target/${target}/release/aizome" \
        ${cargo}/bin/cargo test --offline --target ${target} --release -p aizome-comp-process-tests -- --include-ignored
      ${test} -p aizome-kit --lib
      # The tests that start a bus of their own pass without one, skipped.
      if ! command -v dbus-daemon > /dev/null; then
        echo "error: no dbus-daemon, so the bus tests would be skipped" >&2
        exit 1
      fi
      # A successful spawn is not a successful application launch. Gate the
      # shipped shell on process outcomes and its failure/details interface.
      # One run: dependencies built once for all three packages. The screen
      # saver that keeps the screen awake for a video answers real callers
      # on a bus of the test's own, as Files' show-in-folder service does,
      # and the disks client's fake UDisks2 (which stick a confirmation
      # names). Files' regressions from the typestate work run here too.
      ${test} -p aizome-sys -p aizome-shell -p aizome-hako --lib --test file_manager --test screensaver \
        --test disks --test repro_hako_05 --test repro_hako_06 --test repro_hako_08 --test repro_hako_09
      # Tansu, on its own as its doctests are: its units, its sheets, plans
      # and runs on in-memory disks, and plans through the disks client to a
      # fake UDisks2 on a bus of the test's own. No block device is touched.
      ${test} -p aizome-tansu --lib --test repro_tsh_25 --test confirmations --test resize --test udisks --test ui
      # The doctests of every crate with one that must not compile, their
      # error codes checked: what the typestate machines' types rule out.
      source ${../../../nix/checked-doctests.sh}
      found=$(compile_fail_packages crates apps | sort | tr '\n' ' ')
      if [ "$found" != "${lib.concatStringsSep " " doctested} " ]; then
        echo "error: the crates with compile_fail doctests are: $found" >&2
        echo "       package.nix's doctested list says: ${toString doctested}" >&2
        exit 1
      fi
      for package in ${toString doctested}; do
        ${test} --doc -p "$package"
      done
      # Chanoma: its rules, controllers and frontend, and whole evenings
      # played through a core of its tests' own (tests/chanoma.rs).
      ${test} -p aizome-chanoma --lib --test chanoma
      # Controllers and the login screen with one: layouts, the PIN's ten
      # digits and chords, common pads through SDL's own database, and the
      # greeter's screens.
      AIZOME_GAMECONTROLLERDB=${sdl_gamecontrollerdb}/share/gamecontrollerdb.txt \
        ${test} -p aizome-gamepad -p aizome-sofa -p aizome-greeter --lib --test real_pads --test screens
      runHook postCheck
    '';

    installPhase = ''
      runHook preInstall
      rel=target/${target}/release
      lto=target/${target}/release-lto
      mkdir -p $out/bin $out/lib/aizome $out/share/aizome
      install -Dm644 etc/org.aizome.DisplayScales.xml $out/share/dbus-1/interfaces/org.aizome.DisplayScales.xml
      mkdir -p $out/share/accountsservice/interfaces
      ln -s ../../dbus-1/interfaces/org.aizome.DisplayScales.xml $out/share/accountsservice/interfaces/org.aizome.DisplayScales.xml
      install -m755 $rel/aizome $out/bin/aizome
      # The core, the logic it loads, and the std they share.
      install -m644 $rel/libaizome_comp_core.so $rel/libaizome_comp_logic.so $out/lib/aizome/
      install -m644 "$(rustc --print sysroot)"/lib/rustlib/${target}/lib/libstd-*.so $out/lib/aizome/
      find $lto -maxdepth 1 -type f -executable ! -name '*.so' -exec install -m755 -t $out/bin {} +

      # How the compositor was built, for aizome-dev (and the ABI it checks).
      echo '${buildEnv}' | jq --argjson core "$(LD_LIBRARY_PATH=$out/lib/aizome $out/bin/aizome --build-info)" \
        '. + {core: $core}' > $out/share/aizome/build-env.json

      # Session: the login entry, the systemd user units and the portals.
      install -Dm755 session/aizome-session $out/bin/aizome-session
      substituteInPlace $out/bin/aizome-session \
        --replace-fail 'flock -n 9' '${util-linux}/bin/flock -n 9'
      install -Dm644 session/aizome.desktop $out/share/wayland-sessions/aizome.desktop
      shopt -s nullglob
      for unit in session/*.service session/*.target session/*.path apps/*/data/*.service; do
        install -Dm644 "$unit" "$out/lib/systemd/user/$(basename "$unit")"
        substituteInPlace "$out/lib/systemd/user/$(basename "$unit")" \
          --replace-quiet @bindir@ "$out/bin" \
          --replace-quiet @flock@ "${util-linux}/bin/flock" \
          --replace-quiet @systemctl@ "${systemd}/bin/systemctl"
      done
      install -Dm644 session/aizome-portals.conf $out/share/xdg-desktop-portal/aizome-portals.conf
      # Aizome's own backend (file choosers), started by D-Bus as its unit.
      install -Dm644 session/aizome.portal $out/share/xdg-desktop-portal/portals/aizome.portal
      for service in session/dbus/*.service; do
        install -Dm644 "$service" "$out/share/dbus-1/services/$(basename "$service")"
        substituteInPlace "$out/share/dbus-1/services/$(basename "$service")" --replace-fail @bindir@ "$out/bin"
      done

      # Apps: desktop entries and icons.
      for entry in apps/*/data/*.desktop; do
        [ -e "$entry" ] && install -Dm644 "$entry" "$out/share/applications/$(basename "$entry")"
      done
      for icon in icons/apps/*.svg; do
        install -Dm644 "$icon" "$out/share/icons/hicolor/scalable/apps/$(basename "$icon")"
      done
      # Nisshi's reader, run as root only through pkexec under its own
      # polkit action, which names it by this path.
      mkdir -p $out/libexec $out/share/polkit-1/actions
      mv $out/bin/aizome-nisshi-helper $out/libexec/
      substitute apps/nisshi/data/org.aizome.Nisshi.policy.in $out/share/polkit-1/actions/org.aizome.Nisshi.policy \
        --subst-var-by helper $out/libexec/aizome-nisshi-helper
      # The TV account's helper (Settings › Users & Groups), likewise.
      mv $out/bin/aizome-tv-account $out/libexec/
      substitute apps/settei/data/org.aizome.TvAccount.policy.in $out/share/polkit-1/actions/org.aizome.TvAccount.policy \
        --subst-var-by helper $out/libexec/aizome-tv-account
      install -Dm644 apps/hotaru/data/org.aizome.Hotaru.svg $out/share/icons/hicolor/scalable/apps/org.aizome.Hotaru.svg
      install -Dm644 ${ghosttyLicense} $out/share/licenses/hotaru/Ghostty-MIT.txt
      install -m644 crates/hotaru-link-regex/vendor/oniguruma/LICENSE $out/share/licenses/hotaru/Oniguruma-BSD-2-Clause.txt
      install -Dm644 ${uucodeLicense} $out/share/licenses/hotaru/uucode-MIT.txt
      install -Dm644 ${unicodeLicense} $out/share/licenses/hotaru/Unicode-3.0.txt
      install -m644 ../../apps/hotaru/crates/hotaru-sprites/LICENSE.MPL-2.0 $out/share/licenses/hotaru/z2d-MPL-2.0.txt
      install -m644 ../../apps/hotaru/crates/hotaru-sprites/LICENSE.z2d $out/share/licenses/hotaru/z2d-NOTICES.txt
      install -m644 ../../apps/hotaru/crates/hotaru-sprites/LICENSE.zig $out/share/licenses/hotaru/Zig-MIT.txt
      install -m644 ../../apps/hotaru/vendor/simdutf8/LICENSE-MIT $out/share/licenses/hotaru/simdutf8-MIT.txt
      install -m644 ../../apps/hotaru/vendor/simdutf8/LICENSE-Apache $out/share/licenses/hotaru/simdutf8-Apache.txt
      mkdir -p $out/share/hotaru $out/share/terminfo
      cp -r ../../apps/hotaru/resources/shell-integration $out/share/hotaru/
      install -m644 ../../apps/hotaru/resources/LICENSE-MIT $out/share/hotaru/LICENSE-MIT
      install -m644 ../../apps/hotaru/resources/LICENSE-MIT $out/share/licenses/hotaru/Shell-integration-MIT.txt
      install -m644 ../../apps/hotaru/resources/hotaru.terminfo $out/share/hotaru/hotaru.terminfo
      tic -x -o $out/share/terminfo $out/share/hotaru/hotaru.terminfo
      # The Toolchest's mark, for the shell and the login screen.
      install -Dm644 icons/apps/org.aizome.Toolchest.svg $out/share/aizome/mark.svg
      # Yukimi's app, built alone (yukimi.nix): the session's entries for it.
      ln -s ${yukimi}/bin/aizome-yukimi $out/bin/aizome-yukimi
      ln -sf ${yukimi}/share/applications/org.aizome.Yukimi.desktop $out/share/applications/
      ln -sf ${yukimi}/share/icons/hicolor/scalable/apps/org.aizome.Yukimi.svg $out/share/icons/hicolor/scalable/apps/
      mkdir -p $chanoma/bin $chanoma/share/applications $chanoma/share/icons/hicolor/scalable/apps
      mv $out/bin/aizome-chanoma $chanoma/bin/
      mv $out/share/applications/org.aizome.Chanoma.desktop $chanoma/share/applications/
      mv $out/share/icons/hicolor/scalable/apps/org.aizome.Chanoma.svg $chanoma/share/icons/hicolor/scalable/apps/
      # The TV account's session: the compositor alone with Chanoma.
      install -Dm755 apps/chanoma/data/aizome-chanoma-session $chanoma/bin/aizome-chanoma-session
      substituteInPlace $chanoma/bin/aizome-chanoma-session \
        --subst-var-by aizome $out/bin/aizome \
        --subst-var-by chanoma $chanoma/bin/aizome-chanoma
      runHook postInstall
    '';

    postFixup = ''
      for bin in $out/bin/* $chanoma/bin/*; do
        if [ ! -L "$bin" ] && isELF "$bin"; then
          patchelf --add-rpath ${lib.makeLibraryPath runtimeLibs} "$bin"
        fi
      done
      # SDL's controller database, for the buttons of controllers whose
      # drivers name them their own way (crates/aizome-gamepad/src/mapping.rs).
      wrapProgram $chanoma/bin/aizome-chanoma \
        --set-default AIZOME_FONT_DIR ${fonts} \
        --set-default AIZOME_GAMECONTROLLERDB ${sdl_gamecontrollerdb}/share/gamecontrollerdb.txt
      wrapProgram $out/bin/aizome-hotaru \
        --set-default AIZOME_FONT_DIR ${fonts} \
        --set-default HOTARU_FONT_DIR ${hotaruFonts} \
        --set-default HOTARU_RESOURCES_DIR $out/share/hotaru \
        --set-default HOTARU_TERMINFO_DIR $out/share/terminfo
      # The compositor finds its core and std beside it (its own rpath says
      # $ORIGIN/../lib/aizome); they and the logic find each other there.
      for so in $out/lib/aizome/*.so; do
        patchelf --add-rpath '$ORIGIN' "$so"
      done
      # Not in the toolchain's sysroot, where the linker found std: that would
      # keep the compiler (a gigabyte) in the system's closure.
      for f in $out/bin/aizome $out/lib/aizome/*.so; do
        patchelf --set-rpath "$(patchelf --print-rpath "$f" | tr ':' '\n' | grep -v -- '-rustc-' | paste -sd:)" "$f"
      done
      patchelf --add-rpath ${lib.makeLibraryPath runtimeLibs} $out/lib/aizome/libaizome_comp_core.so
    '';

    passthru = {
      providedSessions = [ "aizome" ];
      inherit buildEnv dependencies yukimi;
    };

    meta = {
      description = "Aizome, Sekka's desktop environment, on Sukumo, its native Rust toolkit";
      homepage = "https://github.com/bitemyapp/sekka/tree/main/desktop/aizome";
      license = with lib.licenses; [
        mpl20
        bsd2
        mit
        asl20
      ];
      mainProgram = "aizome";
      platforms = lib.platforms.linux;
    };
  }
)
