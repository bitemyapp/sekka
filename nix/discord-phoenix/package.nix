# Adapted from NixOS/nixpkgs#600743 (MIT) until discord-phoenix lands in
# nixos-unstable. Retire this recipe and switch the catalog entry's source back
# to nixpkgs once applicationPkgs.discord-phoenix is available upstream.
{
  lib,
  stdenvNoCC,
  callPackage,
  fetchurl,
  pname ? "discord-phoenix",
  channel ? "stable",
  useFHSEnv ? true,
}:

let
  sources = lib.importJSON ./sources.json;
  inherit (stdenvNoCC.hostPlatform) system;
  channelSources = sources.${channel} or { };
  source = channelSources.${system} or (throw "discord-phoenix: no ${channel} build for ${system}");
  channelName = if channel == "ptb" then "PTB" else lib.toSentenceCase channel;
  desktopName =
    if pname == "discord-phoenix" then "Discord Phoenix" else "Discord Phoenix ${channelName}";
  mkLinux =
    fhs:
    callPackage ./linux.nix (
      platformArgs
      // {
        useFHSEnv = fhs;
        launcher = "Discord${lib.optionalString (channel != "stable") channelName}";
      }
    );
  platformArgs = {
    inherit pname desktopName;
    inherit (source) version;
    src = fetchurl {
      inherit (source) url hash;
      name = "discord-phoenix-${channel}-${source.version}-${system}.distro";
    };
    passthru = {
      tests.noFHSEnv = mkLinux false;
    };
    meta = {
      description = "Discord's native Rust desktop client (${channel} channel)";
      homepage = "https://discord.com/";
      license = lib.licenses.unfree;
      sourceProvenance = [ lib.sourceTypes.binaryNativeCode ];
      platforms = builtins.attrNames channelSources;
      mainProgram = pname;
    };
  };
in
mkLinux useFHSEnv
