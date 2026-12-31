# For a derivation that ships one Cargo test binary to run elsewhere (in a
# VM, on the media): `build` compiles it with `cargo test --no-run` and the
# given arguments, `install` copies it to a path. The binary's path comes from
# Cargo's own messages, never from the target directory's layout, which Cargo
# changes (1.100 moved test binaries out of target/<profile>/deps/ into
# target/<profile>/build/<package>/<hash>/out/). `install` fails unless Cargo
# built exactly one test binary.
{ lib, jq }:
let
  messages = "$NIX_BUILD_TOP/cargo-test-messages.json";
in
{
  build = arguments: ''
    cargo test --no-run --message-format=json-render-diagnostics ${arguments} > "${messages}"
  '';
  install = destination: ''
    runHook preInstall
    jq_out=$(${lib.getExe jq} -r \
      'select(.reason == "compiler-artifact" and .profile.test and .executable != null) | .executable' \
      "${messages}")
    tests=()
    if [ -n "$jq_out" ]; then
      mapfile -t tests <<< "$jq_out"
    fi
    if [ "''${#tests[@]}" -ne 1 ]; then
      echo "error: expected one test binary from cargo test --no-run, got ''${#tests[@]}: ''${tests[*]}" >&2
      exit 1
    fi
    install -Dm755 "''${tests[0]}" "${destination}"
    runHook postInstall
  '';
}
