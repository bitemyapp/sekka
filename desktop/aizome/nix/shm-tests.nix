# A component gate, separate from the shipped compositor: protocol tests
# add Cargo features through their dev-dependencies and therefore cannot
# share the installed core/logic ABI. Pixman and Mesa's software GLES
# importer run without a render node; GBM integration also runs on the host.
{
  lib,
  stdenv,
  rustPlatform,
  pkg-config,
  formats,
  libglvnd,
  mesa,
  libxkbcommon,
  wayland,
  fontconfig,
  makeFontsConf,
  noto-fonts-cjk-sans,
  buildInputs,
  fonts,
  workspace,
}:
let
  manifest = builtins.fromTOML (builtins.readFile ../Cargo.toml);
  backend = builtins.fromTOML (builtins.readFile ../wayland-backend/Cargo.toml);
  # The focused integration test uses no upstream dev-dependencies or the
  # legacy raw-window-handle 0.5 client integration. Cargo resolves optional
  # dependencies even when disabled; keep both outside the vendor closure.
  backendManifest = (formats.toml { }).generate "wayland-backend-identity-Cargo.toml" (
    builtins.removeAttrs backend [ "dev-dependencies" ]
    // {
      dependencies = builtins.removeAttrs backend.dependencies [ "raw-window-handle" ];
      # Preserve the cfg name without resolving its unused dependency.
      features = backend.features // { raw-window-handle = [ ]; };
    }
  );
  smithay = builtins.fromTOML (builtins.readFile ../smithay/Cargo.toml);
  smithaySpec = manifest.workspace.dependencies.smithay;
  selected =
    (smithaySpec.features or [ ]) ++ lib.optional (smithaySpec.default-features or true) "default";
  enabled = map (item: item.key) (
    builtins.genericClosure {
      # The native destruction controls also activate the system backend.
      # Retain its dependency/feature edges without enabling it for the
      # ordinary Rust-backend invocation below.
      startSet = map (key: { inherit key; }) (selected ++ [ "use_system_lib" ]);
      operator = item: map (key: { inherit key; }) (smithay.features.${item.key} or [ ]);
    }
  );
  enabledDependency =
    name:
    lib.elem name enabled
    || lib.elem "dep:${name}" enabled
    || lib.any (feature: lib.hasPrefix "${name}/" feature) enabled;
  needed = lib.filterAttrs (name: spec: !(spec.optional or false) || enabledDependency name);
  dependencies = needed smithay.dependencies;
  buildDependencies = needed smithay.build-dependencies;
  unitDevDependencies = builtins.removeAttrs (smithay.dev-dependencies or { }) [
    "clap"
    "criterion"
    "image"
    "tracing-subscriber"
  ];
  featureAvailable =
    feature:
    let
      name = lib.removeSuffix "?" (builtins.head (lib.splitString "/" (lib.removePrefix "dep:" feature)));
    in
    builtins.hasAttr feature smithay.features
    || builtins.hasAttr name dependencies
    || builtins.hasAttr name buildDependencies;
  # These upstream dependencies serve examples/benchmarks, not src/'s unit
  # tests. Omitting them lets this standalone library check use Aizome's
  # existing lock/vendor closure. Cargo also resolves disabled optional
  # dependencies in a standalone root package: keep only the feature and
  # dependency closure Aizome activates (without adding e.g. Vulkan's ash).
  # Keep actual unit-test dev-dependencies (e.g. generated Wayland clients).
  # Using one of the omitted upstream dependencies in a unit test fails
  # compilation until the omission and vendor closure are updated.
  unitManifest = (formats.toml { }).generate "smithay-unit-Cargo.toml" (
    builtins.removeAttrs smithay [
      "dev-dependencies"
      "example"
      "bench"
    ]
    // {
      inherit dependencies;
      build-dependencies = buildDependencies;
      dev-dependencies = unitDevDependencies;
      # Keep the declared cfg names, but do not resolve inactive feature
      # edges such as use_bindgen -> drm-ffi/use_bindgen.
      features = lib.mapAttrs (
        name: values: if lib.elem name enabled then lib.filter featureAvailable values else [ ]
      ) smithay.features;
      # In particular, winit's Android dependency resolves simdutf8 from
      # Hotaru's audited copy, just as Aizome does, even on a Linux target.
      patch.crates-io = lib.mapAttrs (
        _: spec: if spec ? path then spec // { path = "../${spec.path}"; } else spec
      ) manifest.patch.crates-io;
    }
  );
  features = lib.concatStringsSep "," selected;
  target = stdenv.hostPlatform.rust.rustcTarget;
  cargo = "${rustPlatform.rust.cargo}/bin/cargo";
in
rustPlatform.buildRustPackage {
  pname = "aizome-shm-tests";
  version = "0.1.0";
  src = workspace.withCrates {
    crates = [
      "desktop/aizome/crates/aizome-comp"
      "desktop/aizome/crates/aizome-comp-logic"
      "desktop/aizome/crates/aizome-dev"
      "desktop/aizome/smithay"
    ];
    extras = [
      ../scripts/smithay-inputs.txt
      ../session/aizome.service
      ../wayland-backend/tests/backend_identity.rs
    ];
  };
  sourceRoot = "aizome-source/desktop/aizome";
  cargoDeps = workspace.vendor;
  inherit buildInputs;
  nativeBuildInputs = [
    pkg-config
    rustPlatform.bindgenHook
  ];
  # Plain Cargo, as in package.nix: cargo-auditable changes workspace
  # symbols, while the binary and its loaded logic must match each other.
  buildPhase = ''
    runHook preBuild
    export RUSTC_WRAPPER=$PWD/scripts/rustc-wrapper
    ${cargo} test --offline --target ${target} --release --no-run \
      -p aizome-comp -p aizome-comp-logic --test protocols
    runHook postBuild
  '';
  doCheck = true;
  checkPhase = ''
    runHook preCheck
    export AIZOME_FONT_DIR=${fonts}
    export FONTCONFIG_FILE=${
      makeFontsConf {
        fontDirectories = [
          fonts
          noto-fonts-cjk-sans
        ];
      }
    }
    export LD_LIBRARY_PATH=${
      lib.makeLibraryPath [
        libglvnd
        libxkbcommon
        wayland
        fontconfig
      ]
    }
    # Select Mesa explicitly: sandboxed builders have no render node or
    # host driver configuration. EGLDevice exposes its software renderer.
    export LIBGL_ALWAYS_SOFTWARE=1
    export LIBGL_DRIVERS_PATH=${mesa}/lib/dri
    export __EGL_VENDOR_LIBRARY_FILENAMES=${mesa}/share/glvnd/egl_vendor.d/50_mesa.json
    # Run every protocol module and exclude GPU-only cases explicitly. Each
    # Pixman case asserts the renderer actually selected by the compositor.
    ${cargo} test --offline --target ${target} --release \
      -p aizome-comp -p aizome-comp-logic --test protocols -- --skip _gles --test-threads=1
    ${cargo} test --offline --target ${target} --release -p aizome-comp-core --lib
    ${cargo} test --offline --target ${target} --release -p aizome-dev

    cp Cargo.lock wayland-backend/Cargo.lock
    cp ${backendManifest} wayland-backend/Cargo.toml
    ${cargo} test --offline --target ${target} --release --manifest-path wayland-backend/Cargo.toml \
      --test backend_identity
    ${cargo} test --offline --target ${target} --release --manifest-path wayland-backend/Cargo.toml \
      --test backend_identity --features server_system

    # Smithay remains outside the compositor workspace. Its complete src/
    # unit tests run under the exact feature list Aizome takes from the fork.
    cp Cargo.lock smithay/Cargo.lock
    cp ${unitManifest} smithay/Cargo.toml
    ${cargo} test --offline --target ${target} --release --manifest-path smithay/Cargo.toml \
      --lib --no-default-features --features ${lib.escapeShellArg features}
    # Fail rather than skip if software GLES is unavailable. GBM-backed
    # early-import and compositor cases require a render node and remain
    # covered by the strict host run documented in smithay/SEKKA.md.
    SMITHAY_TEST_REQUIRE_GLES=1 ${cargo} test --offline --target ${target} --release \
      --manifest-path smithay/Cargo.toml --lib --no-default-features \
      --features ${lib.escapeShellArg features} backend::renderer::gles::shm_import_tests \
      -- --nocapture --test-threads=1
    # Foreign C resource destruction uses the system backend's listener
    # ordering. Exercise that boundary in the sandbox as well.
    ${cargo} test --offline --target ${target} --release --manifest-path smithay/Cargo.toml \
      --lib --no-default-features --features ${lib.escapeShellArg "${features},use_system_lib"} \
      native_buffer_lifecycle_tests -- --test-threads=1
    runHook postCheck
  '';
  installPhase = ''
    touch $out
  '';
  dontFixup = true;
}
