# Runtimes for open models on a local NVIDIA GPU, for development work such
# as the agent evaluations (tests/agent-evals). Not shipped in the ISO or
# installed systems, and not among `checks`: CUDA is unfree and these are
# built only for the GPU at hand.
#
#     nix build .#local-models.llama-cpp -o .work/llama-cpp
#     nix run .#local-models.serve -- --help
#
# docs/local-models.md compares the runtimes measured on an RTX 5090.
{
  nixpkgs,
  system,
  # CUDA compute capabilities to build kernels for: 12.0 is the RTX 50
  # series (SM120). Building one architecture keeps the build short.
  cudaCapabilities ? [ "12.0" ],
}:
let
  cudaPkgs = import nixpkgs {
    inherit system;
    config = {
      allowUnfree = true;
      inherit cudaCapabilities;
      cudaForwardCompat = false;
    };
  };
  pkgs = nixpkgs.legacyPackages.${system};
  llama-cpp = cudaPkgs.llama-cpp.override { cudaSupport = true; };
in
{
  inherit llama-cpp;
  # Evaluation-only Dory support, pinned to the revision in NVIDIA's model
  # card. This does not change Tasuke's runtime or the ordinary eval baseline.
  llama-cpp-dory = llama-cpp.overrideAttrs (old: {
    version = "dory-98a74c9";
    npmDepsHash = "sha256-hqYzdp1FwPhYkBP278fQXgY9NCKB6Q3P6Gko7BfP0m0=";
    src = pkgs.fetchFromGitHub {
      owner = "brianchmielNV";
      repo = "llama.cpp";
      rev = "98a74c97ea09ac72f6ceda1559808fc0a2f447ce";
      hash = "sha256-j/kJtFGVLZ+BXEsQLPHo1LoH4n4H7Bn+QZU06IqY7G4=";
    };
    # The branch adds a state-restore test whose CTest fixture downloads a
    # tiny model, even though the base package excludes download tests. Seed
    # the exact upstream-hashed fixture so the check stays sandboxed/offline.
    preCheck = (old.preCheck or "") + ''
      mkdir -p tinyllamas
      cp ${
        pkgs.fetchurl {
          url = "https://huggingface.co/ggml-org/models/resolve/main/tinyllamas/stories15M-q4_0.gguf";
          sha256 = "66967fbece6dbe97886593fdbb73589584927e29119ec31f08090732d1861739";
        }
      } tinyllamas/stories15M-q4_0.gguf
    '';
    cmakeFlags =
      builtins.filter (
        flag:
        !(pkgs.lib.hasPrefix "-DLLAMA_BUILD_NUMBER" flag)
        && !(pkgs.lib.hasPrefix "-DLLAMA_BUILD_COMMIT" flag)
      ) old.cmakeFlags
      ++ [
        "-DLLAMA_BUILD_NUMBER=0"
        "-DLLAMA_BUILD_COMMIT=98a74c97ea09ac72f6ceda1559808fc0a2f447ce"
        "-DLLAMA_BUILD_APP=OFF"
        "-DLLAMA_BUILD_UI=OFF"
        "-DLLAMA_USE_PREBUILT_UI=OFF"
      ];
  });
  # One command for every runtime and model the evaluations use
  # (tests/agent-evals/models.toml): llama.cpp from this flake, vLLM and
  # SGLang from their pinned upstream containers.
  serve = pkgs.writeShellApplication {
    name = "sekka-model-server";
    runtimeInputs = [
      pkgs.python3
      pkgs.curl
      pkgs.coreutils
    ];
    text = ''
      export SEKKA_LLAMA_SERVER=${llama-cpp}/bin/llama-server
      export SEKKA_LLAMA_BENCH=${llama-cpp}/bin/llama-bench
      export SEKKA_MODELS_TOML=''${SEKKA_MODELS_TOML:-${../tests/agent-evals/models.toml}}
      exec python3 -I ${../tests/agent-evals/serve.py} "$@"
    '';
  };
}
