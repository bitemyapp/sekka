# #520. Build regular files with mkfs.xfs -p in the Nix sandbox. No mounts
# or block devices are needed to exercise the installed GRUB's XFS reader.
{
  pkgs,
  grub,
  installed,
  installer,
}:
let
  eval =
    modules:
    installed.extendModules {
      modules = [
        {
          boot.loader.grub = {
            enable = true;
            device = "/dev/vda";
          };
          fileSystems."/" = {
            fsType = "xfs";
            device = "/dev/disk/by-uuid/fixture";
          };
        }
      ]
      ++ modules;
    };
  standalone = eval [ ];
  genkan =
    extra:
    eval [
      { calamares.installUser = "installer"; }
      extra
    ];
  legacy = genkan { };
  package = extra: (genkan extra).pkgs.grub2.outPath;
  contract = system: system.config.boot.bootspec.extensions."computer.sekka.boot.v1";
  fresh = eval [
    {
      calamares.grubOnBootDisk = true;
      boot.loader.grub.device = pkgs.lib.mkForce "";
    }
  ];
  rejected =
    extra:
    let
      system = genkan extra;
    in
    builtins.any (
      a: !a.assertion && pkgs.lib.hasPrefix "calamares.grubOnBootDisk" a.message
    ) system.config.assertions;
  loader = extra: (genkan extra).config.system.build.installBootLoader.name;
  # NixOS uses mountPoint in fstab. The attribute name is only its default.
  namedBoot =
    mountPoint:
    (eval [
      {
        calamares.installUser = "installer";
        fileSystems.bootfs = {
          inherit mountPoint;
          device = "/dev/fixture";
          fsType = "ext4";
        };
      }
    ]).config.system.build;
  namedRoot =
    mountPoint:
    (eval [
      {
        calamares.installUser = "installer";
        fileSystems = pkgs.lib.mkForce {
          rootfs = {
            inherit mountPoint;
            device = "/dev/disk/by-uuid/fixture";
            fsType = "xfs";
          };
          "/boot" = {
            mountPoint = "/boot/efi";
            device = "/dev/fixture";
            fsType = "vfat";
          };
        };
      }
    ]).config.system.build;
  withChild = {
    boot.loader.grub.device = pkgs.lib.mkForce "";
    boot.loader.grub.devices = [ "/dev/vdb" ];
    specialisation.recovery.configuration.boot.kernelParams = [ "recovery" ];
  };
  devicesOnly = genkan withChild;
  native = genkan (withChild // { calamares.grubOnBootDisk = false; });
  nativeChild = native.config.specialisation.recovery.configuration;
  mirrored =
    path: device:
    eval [
      {
        calamares.installUser = "installer";
        boot.loader.grub.device = pkgs.lib.mkForce "";
        boot.loader.grub.mirroredBoots = [
          {
            inherit path;
            devices = [ device ];
          }
        ];
      }
    ];
  separateMirror = eval [
    {
      calamares.installUser = "installer";
      boot.loader.grub.device = pkgs.lib.mkForce "";
      boot.loader.grub.mirroredBoots = [
        {
          path = "/boot1";
          devices = [ "/dev/vdb" ];
        }
      ];
      fileSystems.bootfs = {
        mountPoint = "/boot1";
        device = "/dev/fixture";
        fsType = "ext4";
      };
    }
  ];
  aliases = eval [
    {
      calamares.installUser = "installer";
      boot.loader.grub.devices = [ "/dev//vda" ];
    }
  ];
  mirroredOnly = mirrored "/boot" "/dev/vdb";
  zfsVariant = eval [
    {
      calamares.installUser = "installer";
      boot.loader.grub.zfsSupport = true;
    }
  ];
in
# NixOS adds nodev to the singular option on a child but inherited
# plural devices survive. A managed child must never reach the native installer.
assert
  devicesOnly.config.specialisation.recovery.configuration.system.build.installBootLoader.name
  == "install-sekka-grub";
# Exercise the same module import used by existing installed flakes.
assert separateMirror.config.system.build.grub.outPath == pkgs.grub2.outPath;
assert (contract separateMirror).mode == "native";
assert aliases.config.system.build.installBootLoader.name == "install-sekka-grub";
assert
  pkgs.lib.sort builtins.lessThan (contract aliases).devices == [
    "/dev//vda"
    "/dev/vda"
  ];
assert (contract fresh).mode == "managed";
assert (contract fresh).devices == [ "nodev" ];
assert (contract fresh).grub == grub.outPath;
assert (contract fresh).rootUuid == "fixture";
assert (contract fresh).target == "i386-pc";
assert (contract fresh).renderer == toString fresh.config.system.build.installBootLoader.renderer;
assert (contract fresh).program == pkgs.lib.getExe (import ./sekka-grub.nix { inherit pkgs; });
assert rejected { calamares.grubOnBootDisk = true; };
# NixOS merges a device into mirroredBoots. Repeating its /boot
# path is a conflicting target, not an independent boot filesystem.
assert rejected {
  boot.loader.grub.mirroredBoots = [
    {
      path = "/./boot//";
      devices = [ "/dev/vdb" ];
    }
  ];
};
assert rejected {
  calamares.grubOnBootDisk = true;
  boot.loader.grub.device = pkgs.lib.mkForce "";
  boot.loader.grub.efiSupport = true;
};
assert (contract standalone).mode == "native";
assert installed.pkgs.grub2.outPath == pkgs.grub2.outPath;
assert legacy.pkgs.grub2.outPath == grub.outPath;
assert package { boot.loader.grub.efiSupport = true; } == pkgs.grub2.outPath;
assert
  package {
    fileSystems."/boot" = {
      device = "/dev/fixture";
      fsType = "ext4";
    };
  } == pkgs.grub2.outPath;
assert package { fileSystems."/".fsType = pkgs.lib.mkForce "ext4"; } == pkgs.grub2.outPath;
assert builtins.all
  (
    build: build.grub.outPath == pkgs.grub2.outPath && build.installBootLoader.name == "install-grub.sh"
  )
  (
    map namedBoot [
      "/boot"
      "/.//boot/."
    ]
  );
assert builtins.all
  (build: build.grub.outPath == grub.outPath && build.installBootLoader.name == "install-sekka-grub")
  (
    map namedRoot [
      "/"
      "//."
    ]
  );
assert legacy.config.system.build.installBootLoader.name == "install-sekka-grub";
assert standalone.config.system.build.installBootLoader.name == "install-grub.sh";
assert
  loader { boot.loader.grub.device = pkgs.lib.mkForce "/dev/disk/by-id/ata-fixture"; }
  == "install-sekka-grub";
assert loader { boot.loader.grub.device = pkgs.lib.mkForce "nodev"; } == "install-grub.sh";
assert loader { boot.loader.grub.devices = [ "nodev" ]; } == "install-sekka-grub";
# Do not assume two spellings are distinct disks. The writer rejects conflicts.
assert loader { boot.loader.grub.devices = [ "/dev/vdb" ]; } == "install-sekka-grub";
# Opting out of the managed writer still needs the XFS reader fix.
assert (contract native).mode == "native";
assert native.config.system.build.installBootLoader.name == "install-grub.sh";
assert native.config.system.build.grub.outPath == grub.outPath;
assert nativeChild.system.build.installBootLoader.name == "install-grub.sh";
assert nativeChild.system.build.grub.outPath == grub.outPath;
assert
  loader {
    boot.loader.grub.mirroredBoots = [
      {
        path = "/boot1";
        devices = [ "/dev/vdb" ];
      }
    ];
  } == "install-grub.sh";
assert loader { fileSystems."/".device = pkgs.lib.mkForce null; } == "install-grub.sh";
assert devicesOnly.config.system.build.installBootLoader.name == "install-sekka-grub";
assert (contract devicesOnly).devices == [ "/dev/vdb" ];
assert (contract mirroredOnly).mode == "legacy";
assert (contract mirroredOnly).devices == [ "/dev/vdb" ];
assert builtins.all
  (
    path:
    let
      system = mirrored path "/dev/vdb";
    in
    (contract system).bootPath == path
    && (contract system).efiMountPoint == path
    && system.config.system.build.installBootLoader.name == "install-sekka-grub"
  )
  [
    # More aliases are covered by the Rust tests without paying for a
    # separate installed-system evaluation per spelling.
    "//./boot//."
    "/boot1"
  ];
assert zfsVariant.config.system.build.grub.outPath != zfsVariant.pkgs.grub2.outPath;
assert (contract zfsVariant).grub == zfsVariant.config.system.build.grub.outPath;
assert builtins.any (
  p: toString p == toString (import ./sekka-grub.nix { inherit pkgs; })
) installer.config.system.extraDependencies;
assert builtins.any (p: toString p == grub.outPath) installer.config.system.extraDependencies;
assert
  ((pkgs.extend (import ./overlays/grub.nix)).extend (import ./overlays/grub.nix)).grub2.outPath
  == grub.outPath;
pkgs.runCommand "grub-xfs-btree"
  {
    nativeBuildInputs = [
      grub
      pkgs.xfsprogs
      pkgs.python3
    ];
  }
  ''
    python3 - <<'PY'
    from pathlib import Path
    from shutil import copyfile
    from subprocess import run, check_output

    store = "/nix/store"
    initrd = f"{store}/{'z' * 32}-initrd"
    Path("payload").write_bytes(bytes(range(256)) * 256)
    Path("tiny").write_bytes(b"sekka" * 400)

    def image(name, count, level, *options):
        with open("prototype", "w") as proto:
            print("dummy\n0 0\nd--755 0 0\n nix d--755 0 0\n  store d--755 0 0", file=proto)
            for i in range(count):
                print(f"   {i:032x}-sekka-store-entry-{i:05d} ---644 0 0 tiny", file=proto)
            print(f"   {Path(initrd).name} ---644 0 0 payload\n  $\n $\n$", file=proto)
        run(["mkfs.xfs", "-q", *options, "-d", f"file=1,name={name},size=320m",
             "-p", "prototype"], check=True)
        info = check_output(["xfs_db", "-r", name, "-c", f"path {store}", "-c",
                             "p core.format core.forkoff u3.bmbt.level"], text=True)
        print(name, info, flush=True)
        fields = dict(line.split(" = ") for line in info.splitlines())
        assert fields["core.format"] == "3 (btree)"
        assert int(fields["u3.bmbt.level"]) == level
        assert (int(fields["core.forkoff"]) > 0) == (name != "compat")
        if name == "default":
            stock = run(["${pkgs.grub2}/bin/grub-fstest", name, "cmp", initrd, "payload"],
                        capture_output=True, text=True)
            assert stock.returncode > 0 and "invalid number of XFS root keys" in stock.stderr, stock
        run(["grub-fstest", name, "cmp", initrd, "payload"], check=True)

    # Both split and unsplit inode forks, then an external internal node.
    image("default", 2500, 1)
    image("compat", 2500, 1, "-n", "parent=0", "-i", "exchange=0", "-i", "nrext64=0")
    image("deep", 32000, 2, "-b", "size=1024")

    def reject(source, error, *edits):
        copyfile(source, "bad")
        commands = [arg for edit in edits for arg in ("-c", edit)]
        run(["xfs_db", "-x", "bad", *commands], check=True)
        result = run(["grub-fstest", "bad", "cmp", initrd, "payload"], capture_output=True, text=True)
        assert result.returncode > 0 and error in result.stderr, result

    # Corrupt geometry, fork bounds or counts must fail before an out-of-bounds read.
    child = "addr u3.bmbt.ptrs[1]"
    reject("default", "invalid number of XFS root keys", f"path {store}", "write -c u3.bmbt.numrecs 255")
    reject("deep", "invalid number of XFS root keys", f"path {store}", child, "write -c numrecs 4096")
    reject("default", "invalid number of XFS extents", f"path {store}", child, "write -c numrecs 4096")
    reject("default", "invalid number of XFS extents", f"path {initrd}", "write -c core.nextents 255")
    reject("default", "invalid XFS data fork", f"path {store}", "write -c core.forkoff 255")
    reject("default", "unknown filesystem", "sb 0", "write -c blocksize 8192")
    PY
    touch "$out"
  ''
