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
  package = extra: (eval [ extra ]).pkgs.grub2.outPath;
  loader =
    extra:
    (eval [
      { calamares.installUser = "installer"; }
      extra
    ]).config.system.build.installBootLoader.name;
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
  devicesOnly = eval [
    {
      calamares.installUser = "installer";
      boot.loader.grub.device = pkgs.lib.mkForce "";
      boot.loader.grub.devices = [ "/dev/vdb" ];
    }
  ];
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
  mirroredOnly = mirrored "/boot" "/dev/vdb";
  zfsVariant = eval [
    {
      calamares.installUser = "installer";
      boot.loader.grub.zfsSupport = true;
    }
  ];
in
# Exercise the same module import used by existing installed flakes.
assert installed.pkgs.grub2.outPath == pkgs.grub2.outPath;
assert package { } == grub.outPath;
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
  (build: build.grub.outPath == grub.outPath && build.installBootLoader.name == "install-grub-xfs")
  (
    map namedRoot [
      "/"
      "//."
    ]
  );
assert loader { } == "install-grub-xfs";
assert (eval [ ]).config.system.build.installBootLoader.name == "install-grub.sh";
assert
  loader { boot.loader.grub.device = pkgs.lib.mkForce "/dev/disk/by-id/ata-fixture"; }
  == "install-grub.sh";
assert loader { boot.loader.grub.device = pkgs.lib.mkForce "nodev"; } == "install-grub.sh";
assert loader { boot.loader.grub.devices = [ "nodev" ]; } == "install-grub-xfs";
assert loader { boot.loader.grub.devices = [ "/dev/vdb" ]; } == "install-grub.sh";
assert loader { fileSystems."/".device = pkgs.lib.mkForce null; } == "install-grub.sh";
assert devicesOnly.config.system.build.installBootLoader.name == "install-grub-xfs";
assert pkgs.lib.hasInfix "/dev/vdb" devicesOnly.config.system.build.installBootLoader.text;
assert pkgs.lib.hasInfix "boot.loader.grub.devices"
  devicesOnly.config.system.build.installBootLoader.text;
assert mirroredOnly.config.system.build.installBootLoader.name == "install-grub-xfs";
assert pkgs.lib.hasInfix "/dev/vdb" mirroredOnly.config.system.build.installBootLoader.text;
assert pkgs.lib.hasInfix "boot.loader.grub.mirroredBoots"
  mirroredOnly.config.system.build.installBootLoader.text;
assert builtins.all
  (path: (mirrored path "/dev/vdb").config.system.build.installBootLoader.name == "install-grub-xfs")
  [
    "/boot/"
    "/boot//"
    "/./boot/"
    "/boot/."
    "//boot"
  ];
assert builtins.all
  (device: (mirrored "/boot" device).config.system.build.installBootLoader.name == "install-grub-xfs")
  [
    "/dev//vdb"
    "/dev/./vdb"
  ];
assert builtins.all
  (path: (mirrored path "/dev/vdb").config.system.build.installBootLoader.name == "install-grub.sh")
  [
    "/boot-other"
    "/boot/../boot"
  ];
assert pkgs.lib.hasInfix "--arg mount /boot/"
  (mirrored "/boot/" "/dev/vdb").config.system.build.installBootLoader.text;
assert zfsVariant.config.system.build.grub.outPath != zfsVariant.pkgs.grub2.outPath;
assert zfsVariant.config.system.build.installBootLoader.name == "install-grub-xfs";
assert pkgs.lib.hasInfix
  (builtins.unsafeDiscardStringContext zfsVariant.config.system.build.grub.outPath)
  zfsVariant.config.system.build.installBootLoader.text;
assert
  !(pkgs.lib.hasInfix (builtins.unsafeDiscardStringContext zfsVariant.pkgs.grub2.outPath) zfsVariant.config.system.build.installBootLoader.text);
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
