# Aizu (bitemyapp/Signal-Desktop, branch `aizome`), Aizome's third-party native
# Wayland Signal client, built against Aizome's widget kit and Sukumo from
# desktop/aizome and backed by Signal-Desktop's official headless Node 24 core.
{
  pkgs,
  aizu,
  fonts,
}:
let
  inherit (pkgs) lib;
  signalPkg = builtins.fromJSON (builtins.readFile "${aizu}/package.json");
  signalVersion = signalPkg.version;
  hostArch = if pkgs.stdenv.hostPlatform.isAarch64 then "arm64" else "x64";
  rev = aizu.rev or "(not a Git revision)";
  buildEpoch = toString (aizu.lastModified or 1796400000);

  # Narrow Aizome + Sukumo fileset so changes to unrelated Aizome apps do not
  # rebuild Aizu. Mirrors nix/uta.nix.
  aizome = lib.fileset.toSource {
    root = ../desktop/aizome;
    fileset = lib.fileset.unions [
      ../desktop/aizome/Cargo.toml
      ../desktop/aizome/crates/aizome-kit
      ../desktop/aizome/crates/aizome-theme
      ../desktop/aizome/crates/aizome-config
      ../desktop/aizome/crates/aizome-shell-proto
      ../desktop/aizome/sukumo/Cargo.toml
      ../desktop/aizome/sukumo/crates
    ];
  };

  pnpmDeps = pkgs.fetchPnpmDeps {
    pname = "aizome-aizu-core";
    version = signalVersion;
    src = aizu;
    pnpm = pkgs.pnpm_11;
    fetcherVersion = 5;
    hash = "sha256-FHwvbbpkvgpbobL9JqhuUuyCOzXMD1oiWbN8Sh3D9Lk=";
  };

  # Headless Signal-Desktop core bundle (Rolldown CJS chunks + lean Linux
  # node_modules for @signalapp/libsignal-client, @signalapp/sqlcipher,
  # google-libphonenumber, and node-gyp-build).
  core = pkgs.stdenvNoCC.mkDerivation {
    pname = "aizome-aizu-core";
    version = signalVersion;
    src = aizu;
    inherit pnpmDeps;

    nativeBuildInputs = [
      pkgs.nodejs_24
      pkgs.pnpm_11
      pkgs.pnpmConfigHook
    ];

    pnpmInstallFlags = [ "--ignore-scripts" ];
    SOURCE_DATE_EPOCH = buildEpoch;

    buildPhase = ''
      runHook preBuild
      export SOURCE_DATE_EPOCH=${buildEpoch}
      pnpm run build:protobuf
      pnpm run get-expire-time
      pnpm run build:compact-locales
      pnpm run build:emoji-data
      ./node_modules/.bin/rolldown -c aizome/core/rolldown.config.mjs
      runHook postBuild
    '';

    installPhase = ''
      runHook preInstall
      mkdir -p $out/dist $out/config $out/build $out/_locales/en $out/node_modules/@signalapp

      cp -r aizome/core/dist/. $out/dist/
      cp package.json $out/package.json
      cp -r config/. $out/config/
      cp build/emoji-data.json $out/build/emoji-data.json
      cp -r _locales/en/. $out/_locales/en/

      # Dereference pnpm symlinks and keep only the target Linux arch prebuilds.
      cp -rL node_modules/@signalapp/libsignal-client $out/node_modules/@signalapp/libsignal-client
      cp -rL node_modules/@signalapp/sqlcipher $out/node_modules/@signalapp/sqlcipher
      cp -rL node_modules/google-libphonenumber $out/node_modules/google-libphonenumber

      ngb=$(find node_modules/.pnpm -maxdepth 3 -path "*/node_modules/node-gyp-build" -type d | head -n 1)
      test -n "$ngb"
      cp -rL "$ngb" $out/node_modules/node-gyp-build

      for pkg in libsignal-client sqlcipher; do
        pre="$out/node_modules/@signalapp/$pkg/prebuilds"
        if [ -d "$pre" ]; then
          for d in "$pre"/*; do
            if [ "$(basename "$d")" != "linux-${hostArch}" ]; then
              rm -rf "$d"
            fi
          done
        fi
        # Clean broken/pnpm-local .bin shims inside copied packages.
        rm -rf "$out/node_modules/@signalapp/$pkg/node_modules"
      done

      runHook postInstall
    '';
  };

  # Layout matching aizome/Cargo.toml's sibling path to sekka-aizome-kit
  # without modifying upstream Signal-Desktop files.
  rustSource = pkgs.runCommand "aizome-aizu-source" { } ''
    mkdir -p $out/Signal-Desktop $out/sekka-aizome-kit/desktop
    cp -r ${aizu}/aizome $out/Signal-Desktop/aizome
    cp -r ${aizome} $out/sekka-aizome-kit/desktop/aizome
    chmod -R u+w $out/Signal-Desktop/aizome/core
    ln -sfn ${core}/dist $out/Signal-Desktop/aizome/core/dist
  '';

  kitHashes = import ../desktop/aizome/nix/cargo-output-hashes.nix;
  outputHashes = {
    "moxcms-0.8.1" = kitHashes."moxcms-0.8.1";
    "zune-core-0.5.3" = kitHashes."zune-jpeg-0.5.16-rc3";
  };

  # AGPL-3.0-only corresponding source bundle, mirroring nix/uta.nix.
  source = pkgs.linkFarm "aizome-aizu-0.1.0-source" [
    {
      name = "Signal-Desktop";
      path = aizu;
    }
    {
      name = "aizome";
      path = aizome;
    }
    {
      name = "sekka/nix/aizu.nix";
      path = ./aizu.nix;
    }
  ];

  note = pkgs.writeText "aizome-aizu-SOURCE" ''
    Aizu for Signal, as Sekka builds it

    Aizu is Aizome's third-party native Wayland Signal client and is distributed
    under AGPL-3.0-only; see LICENSE beside this file.

    Source: https://github.com/bitemyapp/Signal-Desktop at revision ${rev}
    (Nix: github:bitemyapp/Signal-Desktop/${rev}, ${aizu.narHash or "no narHash"}),
    based on upstream Signal Desktop v${signalVersion}.

    Sekka (https://github.com/bitemyapp/sekka) builds it via nix/aizu.nix
    against Aizome's widget kit and Sukumo from Sekka's desktop/aizome.
    From that Sekka revision, `nix build .#aizu.source` collects these sources.
  '';
in
pkgs.rustPlatform.buildRustPackage {
  pname = "aizome-aizu";
  version = "0.1.0";
  src = rustSource;
  sourceRoot = "aizome-aizu-source/Signal-Desktop/aizome";

  cargoLock = {
    lockFile = "${aizu}/aizome/Cargo.lock";
    inherit outputHashes;
  };

  nativeBuildInputs = [
    pkgs.makeWrapper
    pkgs.nodejs_24
  ];

  AIZOME_FONT_DIR = fonts;
  SIDESTEP_BACKEND = "null";
  AIZU_NODE_BIN = "${pkgs.nodejs_24}/bin/node";
  AIZU_ASSETS_ROOT = "${core}";
  LD_LIBRARY_PATH = lib.makeLibraryPath [
    pkgs.fontconfig
    pkgs.wayland
  ];

  postInstall = ''
    ln -sfn aizome-aizu $out/bin/aizome-signal
    install -Dm644 data/org.aizome.Aizu.desktop $out/share/applications/org.aizome.Aizu.desktop
    install -Dm644 data/org.aizome.Aizu.svg $out/share/icons/hicolor/scalable/apps/org.aizome.Aizu.svg
    install -Dm644 ${aizu}/LICENSE $out/share/doc/aizome-aizu/LICENSE
    install -Dm644 ${note} $out/share/doc/aizome-aizu/SOURCE
    wrapProgram $out/bin/aizome-aizu \
      --set AIZU_NODE_BIN ${pkgs.nodejs_24}/bin/node \
      --set AIZU_CORE_DIR ${core}/dist \
      --set AIZU_ASSETS_ROOT ${core} \
      --prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath [
        pkgs.fontconfig
        pkgs.wayland
      ]} \
      --set-default AIZOME_FONT_DIR ${fonts}
  '';

  passthru = {
    inherit core source;
  };

  meta = {
    description = "Aizome's third-party native Wayland Signal client";
    homepage = "https://github.com/bitemyapp/Signal-Desktop";
    license = lib.licenses.agpl3Only;
    platforms = [
      "x86_64-linux"
      "aarch64-linux"
    ];
    mainProgram = "aizome-aizu";
  };
}
