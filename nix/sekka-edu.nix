# Sekka Edu (bitemyapp/sekka-edu): Sekka Kids, Anzan and Ondoku.
# Built once against Aizome's widget kit, Sukumo and Koe from desktop/aizome,
# then wrapped as three separate packages so each catalog entry installs only
# its own binary, desktop entry, icon and runtime dependencies (only Ondoku
# pulls OpenBLAS, Whisper base.en and Andika).
{
  pkgs,
  sekka-edu,
  fonts,
}:
let
  inherit (pkgs) lib;
  # The kit's crates, Koe (which Ondoku listens with) and Sukumo's crates,
  # with the workspace manifests they inherit from: changes to the rest of
  # Aizome don't rebuild Sekka Edu.
  aizome = lib.fileset.toSource {
    root = ../desktop/aizome;
    fileset = lib.fileset.unions [
      ../desktop/aizome/Cargo.toml
      ../desktop/aizome/crates/aizome-kit
      ../desktop/aizome/crates/aizome-theme
      ../desktop/aizome/crates/aizome-config
      ../desktop/aizome/crates/aizome-shell-proto
      ../desktop/aizome/crates/aizome-ipc
      ../desktop/aizome/apps/koe
      ../desktop/aizome/sukumo/Cargo.toml
      ../desktop/aizome/sukumo/crates
    ];
  };
  kokoro = pkgs.callPackage "${sekka-edu}/nix/kokoro.nix" { };
  whisper = pkgs.callPackage "${sekka-edu}/nix/whisper-base-en.nix" { };
  readingFont = "${pkgs.andika}/share/fonts/truetype/Andika-Regular.ttf";
  libraryPath = lib.makeLibraryPath [
    pkgs.fontconfig
    pkgs.wayland
  ];
  voiceBinPath = lib.makeBinPath [
    pkgs.pipewire
    pkgs.espeak-ng
  ];
  source = pkgs.runCommand "sekka-edu-source" { } ''
    mkdir -p $out/sekka/desktop
    cp -r ${sekka-edu} $out/sekka-edu
    cp -r ${aizome} $out/sekka/desktop/aizome
  '';
  unwrapped = pkgs.rustPlatform.buildRustPackage {
    pname = "sekka-edu-unwrapped";
    version = "0.1.0";
    src = source;
    sourceRoot = "sekka-edu-source/sekka-edu";
    cargoLock.lockFile = "${sekka-edu}/Cargo.lock";
    patches = [
      ./patches/sekka-edu-aizome-kit.patch
      ./patches/sekka-edu-sherpa-onnx-2.patch
    ];
    outputs = [
      "out"
      "kids"
      "anzan"
      "ondoku"
    ];
    nativeBuildInputs = [
      # Koe's whisper.cpp, built by whisper-rs-sys through CMake.
      pkgs.cmake
    ];
    buildInputs = [ pkgs.openblas ];
    nativeCheckInputs = [ pkgs.espeak-ng ];
    # Ondoku listens with Koe's whisper.cpp, with OpenBLAS, which picks
    # kernels for the processor at run time while the rest stays portable
    # (no -march): Sekka's own settings for Koe (desktop/aizome/nix/package.nix).
    buildFeatures = [ "sekka-ondoku/openblas" ];
    dontUseCmakeConfigure = true;
    WHISPER_DONT_GENERATE_BINDINGS = "1";
    BLAS_INCLUDE_DIRS = "${lib.getDev pkgs.openblas}/include";
    OPENBLAS_PATH = "${lib.getLib pkgs.openblas}";
    GGML_NATIVE = "OFF";
    GGML_AVX = "OFF";
    GGML_AVX2 = "OFF";
    GGML_FMA = "OFF";
    GGML_F16C = "OFF";
    # Pictures in the tests are drawn with the session's type, and Ondoku's
    # pages with Andika.
    AIZOME_FONT_DIR = fonts;
    SEKKA_EDU_READING_FONT = readingFont;
    LD_LIBRARY_PATH = libraryPath;
    # Verify Kokoro actually speaks through the packaged sherpa-onnx (2.0+)
    # using espeak-ng IPA phonemization, not a silent fallback.
    postCheck = ''
      SEKKA_EDU_KOKORO=${kokoro} \
      SEKKA_EDU_SHERPA_ONNX=${pkgs.sherpa-onnx}/lib/libsherpa-onnx-c-api.so \
        cargo test --release --offline --target ${pkgs.stdenv.hostPlatform.rust.rustcTargetSpec} \
          -p sekka-voice --test kokoro -- --ignored
    '';
    postInstall = ''
      mkdir -p $kids/bin $anzan/bin $ondoku/bin
      mv $out/bin/sekka-kids $kids/bin/sekka-kids
      mv $out/bin/sekka-anzan $anzan/bin/sekka-anzan
      mv $out/bin/sekka-ondoku $ondoku/bin/sekka-ondoku
      rmdir $out/bin

      install -Dm644 apps/kids/data/computer.sekka.Kids.desktop \
        $kids/share/applications/computer.sekka.Kids.desktop
      install -Dm644 apps/kids/data/computer.sekka.Kids.svg \
        $kids/share/icons/hicolor/scalable/apps/computer.sekka.Kids.svg

      install -Dm644 apps/anzan/data/computer.sekka.Anzan.desktop \
        $anzan/share/applications/computer.sekka.Anzan.desktop
      install -Dm644 apps/anzan/data/computer.sekka.Anzan.svg \
        $anzan/share/icons/hicolor/scalable/apps/computer.sekka.Anzan.svg

      install -Dm644 apps/ondoku/data/computer.sekka.Ondoku.desktop \
        $ondoku/share/applications/computer.sekka.Ondoku.desktop
      install -Dm644 apps/ondoku/data/computer.sekka.Ondoku.svg \
        $ondoku/share/icons/hicolor/scalable/apps/computer.sekka.Ondoku.svg
    '';
    meta = {
      description = "Sekka Edu unwrapped binaries: Sekka Kids, Anzan and Ondoku";
      homepage = "https://github.com/bitemyapp/sekka-edu";
      license = with lib.licenses; [
        mit
        asl20
      ];
      platforms = lib.platforms.linux;
    };
  };
  wrapApp =
    {
      pname,
      binary,
      output,
      description,
      extraArgs ? [ ],
    }:
    pkgs.stdenvNoCC.mkDerivation {
      inherit pname;
      version = unwrapped.version;
      dontUnpack = true;
      dontBuild = true;
      nativeBuildInputs = [ pkgs.makeWrapper ];
      installPhase = ''
        mkdir -p $out/bin $out/share
        cp -r ${output}/share/* $out/share/
        makeWrapper ${output}/bin/${binary} $out/bin/${binary} \
          --set-default SEKKA_EDU_KOKORO ${kokoro} \
          --set-default SEKKA_EDU_SHERPA_ONNX ${pkgs.sherpa-onnx}/lib/libsherpa-onnx-c-api.so \
          --suffix PATH : ${voiceBinPath} \
          --prefix LD_LIBRARY_PATH : ${libraryPath} \
          --set-default AIZOME_FONT_DIR ${fonts} \
          ${lib.escapeShellArgs extraArgs}
      '';
      meta = {
        inherit description;
        homepage = "https://github.com/bitemyapp/sekka-edu";
        license = with lib.licenses; [
          mit
          asl20
        ];
        platforms = lib.platforms.linux;
        mainProgram = binary;
      };
    };
  sekka-kids = wrapApp {
    pname = "sekka-kids";
    binary = "sekka-kids";
    output = unwrapped.kids;
    description = "Sekka Kids: profiles, daily time limits and reports for Sekka Edu";
  };
  sekka-anzan = wrapApp {
    pname = "sekka-anzan";
    binary = "sekka-anzan";
    output = unwrapped.anzan;
    description = "Anzan: a soroban for kindergarten and first grade, then the beads in your head";
  };
  sekka-ondoku = wrapApp {
    pname = "sekka-ondoku";
    binary = "sekka-ondoku";
    output = unwrapped.ondoku;
    description = "Ondoku: read aloud to Fumi the owl, who listens, follows along and helps";
    extraArgs = [
      "--set-default"
      "SEKKA_EDU_WHISPER"
      "${whisper}"
      "--set-default"
      "SEKKA_EDU_READING_FONT"
      readingFont
    ];
  };
in
{
  inherit
    sekka-kids
    sekka-anzan
    sekka-ondoku
    kokoro
    whisper
    unwrapped
    ;
}
