# Private adapter for the pinned NixOS GRUB module. Keep all its option
# merging, XML and menu generation. Drop the entire install/state phase
# in managed configurations, even if a force flag reaches the renderer.
managed:
{
  config,
  options,
  lib,
  modulesPath,
  pkgs,
  ...
}@args:
let
  source = modulesPath + "/system/boot/loader/grub";
  renderOnly =
    src:
    let
      boundary = "# Atomically switch to the new config";
      parts = lib.splitString boundary (builtins.readFile src);
      # Leave new archives under their unique names, so even a successful
      # appender cannot overwrite an archive used by the live menu. Discard
      # partial output from failed appenders before the file-size check.
      candidate =
        lib.replaceStrings
          [
            "if ($current) {"
            ''rename $initrdSecretsPathTemp, $initrdSecretsPath or die "failed to move initrd secrets into place: $!\n";''
            ''. "/kernels/$systemName-secrets";''
          ]
          [
            "unlink $initrdSecretsPathTemp; if ($current) {"
            "$initrdSecretsPath = $initrdSecretsPathTemp;"
            ''. "/kernels/" . basename($initrdSecretsPath);''
          ]
          (builtins.head parts);
    in
    # Review both the cut and the caller whenever either upstream file changes.
    assert
      builtins.hashFile "sha256" src
      == "f3391a9cdfa7c8603eeae094f001f47f372ceb75603d69a47e6775316765bd44";
    assert
      builtins.hashFile "sha256" (source + "/grub.nix")
      == "eafb917928e6f2489563e070b378ad45dbb08b78584db120d54ba3ae274961e1";
    assert builtins.length parts == 2;
    # Rust verifies the candidate before publishing it and pruning kernels.
    pkgs.writeText "render-grub.pl" (
      candidate
      + ''
        writeFile("$tmpFile.keep", encode_json([keys %copied]));
      ''
    );
in
import (source + "/grub.nix") (
  args
  // {
    pkgs = pkgs // {
      replaceVars =
        src:
        pkgs.replaceVars (if managed && baseNameOf src == "install-grub.pl" then renderOnly src else src);
    };
  }
)
