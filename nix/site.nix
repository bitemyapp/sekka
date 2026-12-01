# sekka.computer: static pages built by the Rust generator in site/ from the
# brand tokens, logos and screenshots in this repository, with the fonts it
# serves taken from this Nixpkgs, the home page's video (site/video/), and
# the download worker
# (site/download-worker), which Pages runs for /download/ as _worker.js. The
# output is the directory to deploy, with Wrangler (DEVELOPERS.md).
{
  pkgs,
  revision,
  date,
}:
let
  inherit (pkgs) lib;
  generator = pkgs.rustPlatform.buildRustPackage {
    pname = "sekka-site";
    version = "0.1.0";
    src = lib.fileset.toSource {
      root = ../site;
      fileset = lib.fileset.unions [
        ../site/Cargo.toml
        ../site/Cargo.lock
        ../site/src
        ../site/style.css
        ../site/theme.js
        ../site/video.js
      ];
    };
    cargoLock.lockFile = ../site/Cargo.lock;
    meta.mainProgram = "sekka-site";
  };

  # The download worker, from the site's sources it shares (src/shared.rs).
  workerSource = lib.fileset.toSource {
    root = ../site;
    fileset = lib.fileset.unions [
      ../site/download-worker/Cargo.toml
      ../site/download-worker/Cargo.lock
      ../site/download-worker/src
      ../site/download-worker/pages-shim.js
      ../site/src/shared.rs
    ];
  };
  workerLock = ../site/download-worker/Cargo.lock;

  # Its rendering is plain Rust, tested here on the build machine.
  workerTests = pkgs.rustPlatform.buildRustPackage {
    pname = "sekka-download-worker-tests";
    version = "0.1.0";
    src = workerSource;
    buildAndTestSubdir = "download-worker";
    cargoRoot = "download-worker";
    cargoLock.lockFile = workerLock;
    installPhase = "touch $out";
  };

  # workers-rs' own builder, at the version of the worker crate it pairs
  # with: it compiles the crate for Wasm, runs wasm-bindgen, and bundles the
  # JavaScript that loads it with esbuild. Here it uses these tools rather
  # than downloading its own; wasm-opt is off (Cargo.toml says why).
  workerBuild = pkgs.rustPlatform.buildRustPackage rec {
    pname = "worker-build";
    version = "0.8.5";
    src = pkgs.fetchCrate {
      inherit pname version;
      hash = "sha256-xJjClsC++Kuh6rKGaYRuMdZtHDgJgsyfjtqgH9zDpTk=";
    };
    cargoHash = "sha256-FGZXALvFydgPSxdApiO9WexjlHUSXmc/erH/F/q8/Z0=";
    nativeBuildInputs = [ pkgs.pkg-config ];
    # nixpkgs' cargoSetupHook makes zstd-sys link the system library rather
    # than build its own copy.
    buildInputs = [
      pkgs.openssl
      pkgs.zstd
    ];
    doCheck = false;
  };
  worker = pkgs.stdenv.mkDerivation {
    name = "sekka-download-worker";
    src = workerSource;
    cargoRoot = "download-worker";
    cargoDeps = pkgs.rustPlatform.importCargoLock { lockFile = workerLock; };
    nativeBuildInputs = [
      pkgs.rustPlatform.cargoSetupHook
      pkgs.cargo
      pkgs.rustc
      pkgs.lld
      workerBuild
    ];
    # Exactly the version the crate's Cargo.lock holds.
    WASM_BINDGEN_BIN = lib.getExe' pkgs.wasm-bindgen-cli_0_2_127 "wasm-bindgen";
    ESBUILD_BIN = lib.getExe pkgs.esbuild;
    # The loader Pages needs (the file says why), relative to the crate.
    CUSTOM_SHIM = "pages-shim.js";
    buildPhase = ''
      runHook preBuild
      export HOME=$TMPDIR
      cd download-worker
      worker-build --release
      runHook postBuild
    '';
    installPhase = ''
      runHook preInstall
      mkdir $out
      cp build/worker/shim.mjs $out/index.js
      cp build/worker/index.wasm $out/index.wasm
      runHook postInstall
    '';
  };

  # Only what the pages show: changing anything else leaves the site alone.
  content = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions (
      [
        ../docs/brand/tokens.json
        ../docs/brand/logos
        ../docs/brand/family
        ../docs/images/sekka
        ../site/video
        ../desktop/aizome/icons/apps
        ../desktop/aizome/apps/hotaru/data/org.aizome.Hotaru.svg
      ]
      ++ lib.optional (builtins.pathExists ../site/posts) (
        lib.fileset.fileFilter (file: file.hasExt "md") ../site/posts
      )
    );
  };
  # The screenshots the video draws, as WebP: 1.3 MB where the PNGs are
  # 6.5 MB, at their own size. The video asks for them by their PNG names.
  shots =
    let
      names = [
        "01-desktop-night"
        "03-palette"
        "07-day"
        "13-full-effects"
      ];
      dir = ../desktop/aizome/docs/screenshots;
      source = lib.fileset.toSource {
        root = dir;
        fileset = lib.fileset.unions (map (name: dir + "/${name}.png") names);
      };
    in
    pkgs.runCommand "sekka-video-shots" { nativeBuildInputs = [ pkgs.libwebp ]; } ''
      mkdir $out
      for name in ${lib.escapeShellArgs names}; do
        cwebp -quiet -q 85 -sharp_yuv -metadata none ${source}/$name.png -o $out/$name.webp
      done
    '';
  mono = pkgs.jetbrains-mono;
  sans = pkgs.atkinson-hyperlegible-next;
  render = pkgs.writeShellScript "render-sekka-site" ''
    exec ${lib.getExe generator} \
      --mono "${mono}/share/fonts/truetype/JetBrainsMono[wght].ttf" \
      --mono-license ${mono.src}/OFL.txt \
      --sans "${sans}/share/fonts/truetype/AtkinsonHyperlegibleNext[wght].ttf" \
      --sans-italic "${sans}/share/fonts/truetype/AtkinsonHyperlegibleNext-Italic[wght].ttf" \
      --sans-license ${sans.src}/OFL.txt \
      --cjk ${pkgs.noto-fonts-cjk-serif}/share/fonts/opentype/noto-cjk/NotoSerifCJK-VF.otf.ttc \
      --shots ${shots} "$@"
  '';

  preview = pkgs.writeShellApplication {
    name = "site-preview";
    runtimeInputs = with pkgs; [
      browser-sync
      coreutils
    ];
    text = ''
      if [[ ! -f site/Cargo.toml ]]; then
        echo "Run site-preview from the root of the Sekka checkout." >&2
        exit 1
      fi
      SEKKA_PREVIEW_DIR=$(mktemp -d)
      trap 'rm -rf "$SEKKA_PREVIEW_DIR"' EXIT
      export SEKKA_PREVIEW_DIR SEKKA_SITE_RENDER=${render}
      browser-sync start --config ${../site/preview.cjs}
    '';
  };
in
pkgs.runCommand "sekka-site" { passthru = { inherit preview; }; } ''
  ${render} \
    --repo ${content} \
    --out $out \
    --revision ${lib.escapeShellArg revision} \
    --date ${lib.escapeShellArg date}
  # Pages runs _worker.js/index.js, which loads the module beside it.
  mkdir $out/_worker.js
  cp ${worker}/index.js ${worker}/index.wasm $out/_worker.js/
  : ${workerTests}
''
