# Genkan's BIOS installations on XFS. Only sekka-grub decides whether to
# write a managed disk. An explicit native handoff still needs the XFS fix.
{
  config,
  options,
  lib,
  pkgs,
  ...
}:
let
  grub = config.boot.loader.grub;
  # Only the parent may install. Its specialisations are guarded below.
  intent = if config.isSpecialisation then false else config.calamares.grubOnBootDisk;
  components = path: builtins.filter (part: part != "" && part != ".") (lib.splitString "/" path);
  # Use the mount point in fstab, which can differ from the attribute name.
  mounts = builtins.attrValues config.fileSystems;
  root = lib.findFirst (fs: components fs.mountPoint == [ ]) { } mounts;
  uuidPrefix = "/dev/disk/by-uuid/";
  mirror = builtins.head grub.mirroredBoots;
  path = components mirror.path;
  containsBoot =
    fs:
    let
      parts = components fs.mountPoint;
    in
    parts != [ ] && lib.take (builtins.length parts) path == parts;
  biosRoot =
    grub.enable
    && !grub.efiSupport
    && !grub.enableCryptodisk
    && (root.fsType or null) == "xfs"
    && builtins.isString (root.device or null)
    && lib.hasPrefix uuidPrefix root.device;
  genkan = options.calamares.installUser.isDefined or false;
  legacy = intent == null && genkan;
  supported =
    biosRoot && builtins.length grub.mirroredBoots == 1 && !(builtins.any containsBoot mounts);
  # Preserve the literal device list. Rust checks all constraints, including
  # aliases. Several devices on one boot path require explicit native intent
  # if they really are distinct disks.
  configured = genkan && builtins.any (dev: dev != "nodev") mirror.devices;
  # A native specialisation can inherit a real disk in grub.devices.
  # The reader follows the layout independently of permission to install.
  needsReader = supported && (intent == true || configured);
  managed = needsReader && intent != false;
  package = config.system.build.grub;
  rootUuid = lib.removePrefix uuidPrefix root.device;
  installer =
    renderer:
    pkgs.runCommandLocal "install-sekka-grub" { passthru = { inherit renderer; }; } ''
      ln -s ${program} "$out"
    '';

  program = lib.getExe (import ../nix/sekka-grub.nix { inherit pkgs; });
in
{
  disabledModules = [ "system/boot/loader/grub/grub.nix" ];
  imports = [ (import ./grub-renderer.nix managed) ];

  options.calamares.grubOnBootDisk = lib.mkOption {
    type = lib.types.nullOr lib.types.bool;
    default = null;
    description = ''
      Install BIOS GRUB on the disk containing Genkan's UUID-pinned XFS
      root. Leave unset to verify existing Genkan device settings, or set
      false to delegate a custom layout to the native NixOS installer.
      The XFS reader fix remains active on the same Genkan boot layout.
    '';
  };

  options.system.build.installBootLoader = lib.mkOption {
    apply =
      original:
      if !managed then
        original
      else
        assert lib.hasInfix "-render-grub.pl " original.text;
        installer original;
  };

  # no-clone.nix sets grub.device to nodev, but inherited devices and
  # mirrors survive. Bind the child to the parent's policy even when
  # the child overrides boot options. A menu boot or "test" stays usable.
  options.specialisation = lib.mkOption {
    type = lib.types.attrsOf (
      lib.types.submodule {
        config.configuration = lib.mkIf managed {
          system.build.installBootLoader = lib.mkForce (installer null);
          boot.bootspec.extensions."computer.sekka.boot.v1" = lib.mkForce {
            mode = "specialisation";
            inherit rootUuid program;
          };
        };
      }
    );
  };

  config = {
    # Delay the condition until grub2 is used to avoid a package-set cycle.
    nixpkgs.overlays = [
      (final: prev: {
        grub2 = if needsReader then (import ../nix/overlays/grub.nix final prev).grub2 else prev.grub2;
      })
    ];
    # A top-level devices = [ "nodev" ] would null out system.build.grub.
    boot.loader.grub.mirroredBoots = lib.mkIf (intent == true) [
      {
        path = "/boot";
        devices = [ "nodev" ];
      }
    ];
    assertions = [
      {
        # A device adds its own /boot entry even when mirroredBoots is set.
        # Two writers sharing the same state are not independent mirrors.
        assertion =
          !(legacy && biosRoot && builtins.length grub.mirroredBoots > 1)
          || lib.allUnique (map (m: components m.path) grub.mirroredBoots);
        message = "calamares.grubOnBootDisk requires distinct mirror paths. Replace the old GRUB device instead of adding another target for the same path.";
      }
      {
        assertion =
          intent != true
          || (supported && grub.devices == [ ] && mirror.devices == [ "nodev" ] && mirror.path == "/boot");
        message = "calamares.grubOnBootDisk requires BIOS GRUB on the XFS root. Remove conflicting device or mirror settings.";
      }
      {
        assertion =
          !managed || (grub.extraInstallCommands == "" && grub.extraPrepareConfig == "" && !grub.forcei686);
        message = "Managed GRUB cannot use custom install hooks or forcei686. Review the layout before opting into native GRUB.";
      }
      {
        assertion =
          !managed
          || (
            toString grub.default == "0"
            && !config.virtualisation.xen.enable
            && grub.configurationLimit > 0
            && grub.fsIdentifier != "label"
            && grub.storePath == "/nix/store"
          );
        message = "Managed GRUB requires the default NixOS Linux entry first, UUID-based store access and room for recovery entries.";
      }
      {
        assertion =
          !needsReader || builtins.elem ../nix/patches/grub-xfs-btree-bounds.patch (package.patches or [ ]);
        message = "The Genkan BIOS loader on XFS requires the XFS reader fix.";
      }
    ];
    boot.bootspec.extensions."computer.sekka.boot.v1" =
      if !managed then
        { mode = "native"; }
      else
        {
          mode = if intent == true then "managed" else "legacy";
          inherit rootUuid;
          bootPath = mirror.path;
          inherit (mirror) devices;
          inherit program;
          grub = toString package;
          grubName = lib.getName package;
          grubVersion = lib.getVersion package;
          target = package.grubTarget;
          args = grub.extraGrubInstallArgs;
          inherit (grub)
            forceInstall
            configurationLimit
            extraConfig
            extraPerEntryConfig
            extraEntries
            ;
          efiMountPoint = if mirror.efiSysMountPoint == null then mirror.path else mirror.efiSysMountPoint;
          renderer = toString config.system.build.installBootLoader.renderer;
          utilLinux = "${lib.getBin pkgs.util-linux}/bin";
        };
  };
}
