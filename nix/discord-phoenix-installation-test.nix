# Check Discord Phoenix's catalog integration, unfree/download-only policy,
# coexistence with the Electron Discord package, and packaged Linux outputs.
{
  pkgs,
  inputs,
  applicationCatalog,
  installer,
  discordPhoenix,
}:
let
  inherit (pkgs) lib;
  catalog = applicationCatalog.catalog;
  entry = lib.findFirst (app: app.id == "discord-phoenix") null catalog;
  selected = (applicationCatalog.evaluate [ "discord-phoenix" ]).config;
  both =
    (applicationCatalog.evaluate [
      "discord"
      "discord-phoenix"
    ]).config;
  empty = applicationCatalog.empty.config;
  preloaded = applicationCatalog.preloadedSystem.config;
  freeSystem = inputs.nixpkgs.lib.nixosSystem {
    system = pkgs.stdenv.hostPlatform.system;
    inherit (applicationCatalog) specialArgs;
    modules = [
      inputs.calamares.nixosModules.applications
      {
        calamares.applications = [ "discord-phoenix" ];
        calamares.installUser = "catalog-test";
        nixpkgs.config.allowUnfree = false;
        users.users.catalog-test.isNormalUser = true;
        fileSystems."/" = {
          device = "/dev/disk/by-label/test";
          fsType = "ext4";
        };
        boot.loader.grub.enable = false;
        system.stateVersion = "26.11";
      }
    ];
  };
  redistributes = import ./redistributable.nix { inherit lib; };
  manifest =
    config:
    builtins.fromJSON (
      builtins.unsafeDiscardStringContext config.environment.etc."installer-applications.json".text
    );
  hasPhoenix =
    config:
    lib.any (package: toString package == toString discordPhoenix) config.environment.systemPackages;
  hasLegacyDiscord =
    config:
    lib.any (
      package: lib.isDerivation package && lib.getName package == "discord"
    ) config.environment.systemPackages;
  iso = installer.config;
  freeAssertionsFailed = lib.any (a: !a.assertion) freeSystem.config.assertions;
in
assert entry != null;
assert entry.source == "sekka";
assert !(entry.preload or true);
assert entry.unfree or false;
assert entry.platforms == [ "x86_64-linux" ];
assert !(redistributes discordPhoenix);
assert freeAssertionsFailed;
assert hasPhoenix selected && (manifest selected).selected == [ "discord-phoenix" ];
assert
  hasPhoenix both
  && hasLegacyDiscord both
  &&
    (manifest both).selected == [
      "discord"
      "discord-phoenix"
    ];
assert !hasPhoenix empty && !hasPhoenix preloaded && !hasPhoenix iso;
assert !(builtins.elem "discord-phoenix" (manifest preloaded).selected);
pkgs.runCommand "discord-phoenix-installation" { } ''
  test -x ${discordPhoenix}/bin/discord-phoenix
  desktop=${discordPhoenix}/share/applications/com.discord.libdiscord.desktop
  test -f "$desktop"
  grep -qF 'Name=Discord Phoenix' "$desktop"
  grep -qF 'Exec=discord-phoenix %u' "$desktop"
  test -s ${discordPhoenix}/share/doc/discord-phoenix/ThirdPartyNotices.html
  cat > "$out" <<'JSON'
  ${builtins.toJSON {
    catalog = entry;
    selected = (manifest selected).selected;
    coexistsWithLegacy = (manifest both).selected;
    package = toString discordPhoenix;
    version = discordPhoenix.version;
    redistributable = false;
    isoPreloaded = false;
  }}
  JSON
''
