# Repair standalone `pkgs.discord*` installs (including Yukimi's own catalog)
# with the same NixOS/nixpkgs#596428 backport used by the installer catalog.
final: prev:
let
  fixDiscord = import ../discord-fix.nix {
    inherit (final) lib jq;
    inherit (prev.stdenv.hostPlatform) isLinux;
  };
  names = builtins.filter (name: prev ? ${name}) [
    "discord"
    "discord-ptb"
    "discord-canary"
    "discord-development"
  ];
in
builtins.listToAttrs (
  map (name: {
    inherit name;
    value = fixDiscord prev.${name};
  }) names
)
