# Aizu (bitemyapp/Signal-Desktop, branch `aizome`), Aizome's pure-Rust
# third-party native Wayland Signal client, built against Aizome's widget kit
# and Sukumo from desktop/aizome directly on official signalapp/libsignal and
# libsqlcipher (zero Node.js, zero V8, zero Electron).
{
  pkgs,
  aizu,
  fonts,
}:
let
  inherit (pkgs) lib;
  signalPkg = builtins.fromJSON (builtins.readFile "${aizu}/package.json");
  signalVersion = signalPkg.version;
  rev = aizu.rev or "(not a Git revision)";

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

  # Layout matching aizome/Cargo.toml's sibling path to sekka-aizome-kit and
  # aizu-core/build.rs's relative path to Signal-Desktop/protos/*.proto.
  rustSource = pkgs.runCommand "aizome-aizu-source" { } ''
    mkdir -p $out/Signal-Desktop $out/sekka-aizome-kit/desktop
    cp -r ${aizu}/aizome $out/Signal-Desktop/aizome
    cp -r ${aizu}/protos $out/Signal-Desktop/protos
    cp -r ${aizome} $out/sekka-aizome-kit/desktop/aizome
  '';

  kitHashes = import ../desktop/aizome/nix/cargo-output-hashes.nix;
  outputHashes = {
    "attest-0.1.0" = "sha256-GL/OWYezuSWWYw6gsa4NbDnkyC0Sd59mBq01A+ICpg0=";
    "boring-5.4.0" = "sha256-tCFdD61IJhQAhH6+JHrEkrDTYPwRoT8BZhuyHSV4Rbk=";
    "moxcms-0.8.1" = kitHashes."moxcms-0.8.1";
    "spqr-1.7.0" = "sha256-Mpz07GU97srEZMDo/tZJPDIH484oYWuXqdIu+/uNWRU=";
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
      name = "sekka/desktop/aizome/nix/cargo-output-hashes.nix";
      path = ../desktop/aizome/nix/cargo-output-hashes.nix;
    }
    {
      name = "sekka/nix/aizu.nix";
      path = ./aizu.nix;
    }
  ];

  note = pkgs.writeText "aizome-aizu-SOURCE" ''
    Aizu for Signal, as Sekka builds it

    Aizu is Aizome's pure-Rust third-party native Wayland Signal client and is
    distributed under AGPL-3.0-only; see LICENSE beside this file.

    Source: https://github.com/bitemyapp/Signal-Desktop at revision ${rev}
    (Nix: github:bitemyapp/Signal-Desktop/${rev}, ${aizu.narHash or "no narHash"}),
    consuming Signal protobuf schemas from upstream v${signalVersion} and
    official signalapp/libsignal + libsqlcipher in-process (zero Node.js).

    Sekka (https://github.com/bitemyapp/sekka) builds it via nix/aizu.nix
    against Aizome's widget kit and Sukumo from Sekka's desktop/aizome.
    From that Sekka revision, `nix build .#aizu.source` collects these sources.
  '';

  runtimeLibs = [
    pkgs.sqlcipher
    pkgs.pipewire
    pkgs.libopus
    pkgs.libvpx
    pkgs.fontconfig
    pkgs.wayland
    pkgs.libxkbcommon
    pkgs.libglvnd
  ];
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
    pkgs.cmake
    pkgs.git
    pkgs.makeWrapper
    pkgs.patchelf
    pkgs.perl
    pkgs.pkg-config
    pkgs.protobuf
    pkgs.rustPlatform.bindgenHook
  ];

  buildInputs = [
    pkgs.sqlcipher
    pkgs.pipewire
    pkgs.libopus
    pkgs.libvpx
  ];

  dontUseCmakeConfigure = true;
  PROTOC = "${pkgs.protobuf}/bin/protoc";
  SQLCIPHER_LIB_DIR = "${pkgs.sqlcipher}/lib";
  SQLCIPHER_INCLUDE_DIR = "${pkgs.sqlcipher}/include/sqlcipher";

  AIZOME_FONT_DIR = fonts;
  SIDESTEP_BACKEND = "null";
  LD_LIBRARY_PATH = lib.makeLibraryPath runtimeLibs;

  postInstall = ''
    ln -sfn aizome-aizu $out/bin/aizome-signal
    install -Dm644 data/org.aizome.Aizu.desktop $out/share/applications/org.aizome.Aizu.desktop
    install -Dm644 data/org.aizome.Aizu.svg $out/share/icons/hicolor/scalable/apps/org.aizome.Aizu.svg
    install -Dm644 ${aizu}/LICENSE $out/share/doc/aizome-aizu/LICENSE
    install -Dm644 ${note} $out/share/doc/aizome-aizu/SOURCE
    wrapProgram $out/bin/aizome-aizu \
      --set-default AIZOME_FONT_DIR ${fonts} \
      --prefix PATH : ${lib.makeBinPath [ pkgs.ffmpeg-headless ]}
  '';

  # Run AFTER fixupPhase's patchelf --shrink-rpath so dlopen'd Wayland/EGL/xkb/font
  # libraries stay in ELF RUNPATH without leaking LD_LIBRARY_PATH into xdg-open children.
  postFixup = ''
    patchelf --add-rpath ${lib.makeLibraryPath runtimeLibs} $out/bin/.aizome-aizu-wrapped
  '';

  passthru = {
    inherit source;
  };

  meta = {
    description = "Aizome's pure-Rust third-party native Wayland Signal client";
    homepage = "https://github.com/bitemyapp/Signal-Desktop/tree/aizome/aizome";
    license = lib.licenses.agpl3Only;
    mainProgram = "aizome-aizu";
    platforms = [
      "x86_64-linux"
      "aarch64-linux"
    ];
  };
}
