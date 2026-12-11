# Real legacy BIOS (SeaBIOS + i386-pc GRUB 2.14) QEMU KVM regression check for
# Sekka issue #520:
# - Formats a GPT disk (bios_grub + default mkfs.xfs root, no separate /boot)
#   matching an existing unencrypted legacy BIOS Sekka install.
# - Populates /nix/store into XFS B-tree format (core.format = 3, forkoff > 0)
#   and runs real `grub-install --target=i386-pc`.
# - Boots the disk directly from SeaBIOS (no QEMU -kernel/-initrd) and verifies
#   GRUB 2.14 loads both kernel and initrd for Generation 1.
# - Grows /nix/store with thousands more entries and a Generation 2 kernel and
#   initrd (matching an update), exercises a fragmented i386-pc GRUB heap where
#   `fdiro` lands at a higher address than `node->data` (as happens on real BIOS
#   multi-region e820 maps and menu/font allocations), reboots from SeaBIOS, and
#   verifies GRUB 2.14 loads Generation 2 cleanly with zero XFS errors.
{
  pkgs,
  patchedGrub,
}:
let
  kernel = "${pkgs.linux}/bzImage";
  makeTestInitrd =
    marker:
    pkgs.runCommand "sekka-grub-xfs-initrd-${marker}"
      {
        nativeBuildInputs = [
          pkgs.cpio
          pkgs.gzip
          pkgs.python3
        ];
      }
      ''
                mkdir -p root/bin root/dev
                cp ${pkgs.busybox-sandbox-shell}/bin/busybox root/bin/busybox
                ln -s busybox root/bin/sh
                printf '%s\n' '${marker}' > root/sekka-marker
                # Deterministic 1 MiB blob so the initrd spans multiple XFS blocks.
                python3 -c '
        with open("root/pad.bin", "wb") as f:
            seed = ${if marker == "gen1" then "17" else "53"}
            f.write(bytes(((i * 31 + seed) & 0xFF) for i in range(1024 * 1024)))
        '
                cat <<'INIT' > root/init
        #!/bin/sh
        read marker < /sekka-marker
        echo "SEKKA_GRUB_XFS_BOOT_OK marker=$marker"
        INIT
                chmod +x root/init
                (cd root && find . | sort | cpio -o -H newc --quiet | gzip -1 > $out)
      '';
  gen1Initrd = makeTestInitrd "gen1";
  gen2Initrd = makeTestInitrd "gen2";
in
pkgs.testers.runNixOSTest {
  name = "grub-xfs-btree-vm";
  nodes.machine = {
    boot.supportedFilesystems = [ "xfs" ];
    virtualisation = {
      memorySize = 1024;
      cores = 2;
      emptyDiskImages = [
        {
          size = 1024;
          driveConfig.deviceExtraOpts.serial = "SEKKA_GRUB_XFS_TEST";
        }
      ];
    };
    environment.systemPackages = [
      patchedGrub
      pkgs.parted
      pkgs.python3
      pkgs.xfsprogs
      pkgs.util-linux
    ];
  };
  testScript = ''
    import os
    import subprocess

    disk_by_id = "/dev/disk/by-id/virtio-SEKKA_GRUB_XFS_TEST"
    qemu = "${pkgs.qemu_kvm}/bin/qemu-system-x86_64"
    kernel_src = "${kernel}"
    gen1_initrd = "${gen1Initrd}"
    gen2_initrd = "${gen2Initrd}"
    unicode_pf2 = "${patchedGrub}/share/grub/unicode.pf2"

    def write_grub_cfg(uuid: str, default_idx: int) -> None:
        # In the Gen 2 entry, fill conventional memory (<1 MiB) and leave freed
        # 704 B slots above the main free block in GRUB's i386-pc heap before
        # opening the initrd. grub_xfs_mount()'s realloc (~817 B) cannot fit in
        # a 704 B slot and moves `node->data` lower, while iterate_dir_call_hook()
        # places `fdiro` (~549 B) in a higher 704 B slot — reproducing the
        # real-hardware layout where unpatched GRUB 2.14 fails at xfs.c:622.
        cfg = f"""
    serial --unit=0 --speed=115200
    terminal_input serial console
    insmod gzio
    insmod part_gpt
    insmod xfs
    insmod all_video
    insmod gfxterm
    insmod font
    if loadfont /boot/grub/fonts/unicode.pf2; then
      set gfxmode=auto
      terminal_output gfxterm serial
    else
      terminal_output serial console
    fi
    search --set=drive1 --fs-uuid {uuid}
    set default={default_idx}
    set timeout=0

    menuentry "Sekka Gen 1" {{
      linux ($drive1)/nix/store/11111111111111111111111111111111-linux-gen1/bzImage console=ttyS0,115200 panic=-1
      initrd ($drive1)/nix/store/11111111111111111111111111111111-initrd-gen1/initrd
    }}

    menuentry "Sekka Gen 2" {{
      linux ($drive1)/nix/store/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-linux-gen2/bzImage console=ttyS0,115200 panic=-1
      set _a=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA
      set _q=$_a$_a$_a$_a$_a$_a$_a$_a
      set _w=$_q$_q$_q$_q$_q$_q$_q$_q
      set _f=$_w$_w$_w$_w
      for _i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 32; do
        set _fill_$_i=$_f
      done
      set _w0=$_w
      set _s1=$_q$_a$_a$_a
      set _w1=$_w
      set _s2=$_q$_a$_a$_a
      set _w2=$_w
      set _s3=$_q$_a$_a$_a
      set _w3=$_w
      set _s4=$_q$_a$_a$_a
      set _w4=$_w
      set _s5=$_q$_a$_a$_a
      set _w5=$_w
      set _s6=$_q$_a$_a$_a
      set _w6=$_w
      unset _s6; unset _s5; unset _s4; unset _s3; unset _s2; unset _s1
      initrd ($drive1)/nix/store/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-initrd-gen2/initrd
    }}
    """
        machine.succeed(f"cat <<'GRUBCFG' > /mnt/boot/grub/grub.cfg\n{cfg}\nGRUBCFG")

    def boot_seabios_and_verify(qcow2_path: str, expected_marker: str) -> None:
        cmd = [
            qemu,
            "-enable-kvm",
            "-machine", "pc",
            "-m", "2048",
            "-vga", "std",
            "-display", "none",
            "-serial", "stdio",
            "-monitor", "none",
            "-no-reboot",
            "-drive", f"file={qcow2_path},format=qcow2,if=ide",
        ]
        result = subprocess.run(
            cmd,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=90,
        )
        out = result.stdout
        print(f"=== SeaBIOS boot ({expected_marker}) exit={result.returncode} ===")
        print(out[-4000:])
        assert "invalid number of XFS root keys" not in out, f"GRUB XFS B-tree error:\n{out}"
        assert "invalid number of XFS extents" not in out, f"GRUB XFS extent error:\n{out}"
        assert "VFS: Unable to mount root fs" not in out, f"Initrd failed to load:\n{out}"
        assert f"SEKKA_GRUB_XFS_BOOT_OK marker={expected_marker}" in out, (
            f"Expected boot marker {expected_marker} not found:\n{out}"
        )

    # Phase 1: format GPT (bios_grub + default XFS root), populate B-tree /nix/store,
    # install patched i386-pc GRUB 2.14, and configure Generation 1.
    machine.start()
    machine.wait_for_unit("multi-user.target")
    machine.succeed(
        f"parted -s {disk_by_id} -- mklabel gpt "
        "mkpart bios_grub 1MiB 3MiB set 1 bios_grub on "
        "mkpart root xfs 3MiB 100%"
    )
    machine.succeed("udevadm settle")
    root_part = f"{disk_by_id}-part2"
    machine.succeed(f"mkfs.xfs -f {root_part}")
    uuid = machine.succeed(f"blkid -s UUID -o value {root_part}").strip()
    machine.succeed(f"mkdir -p /mnt && mount {root_part} /mnt")
    machine.succeed(
        "mkdir -p /mnt/boot/grub/fonts "
        "/mnt/nix/store/11111111111111111111111111111111-linux-gen1 "
        "/mnt/nix/store/11111111111111111111111111111111-initrd-gen1"
    )
    machine.succeed(
        "python3 -c '"
        "import os; "
        "[open(f\"/mnt/nix/store/{i:032x}-gen1-pkg-{i:05d}\", \"wb\").write(b\"a\" * 256) for i in range(3000)]"
        "'"
    )
    machine.succeed(
        f"cp {kernel_src} /mnt/nix/store/11111111111111111111111111111111-linux-gen1/bzImage && "
        f"cp {gen1_initrd} /mnt/nix/store/11111111111111111111111111111111-initrd-gen1/initrd && "
        f"cp {unicode_pf2} /mnt/boot/grub/fonts/unicode.pf2"
    )
    machine.succeed(f"grub-install --target=i386-pc --boot-directory=/mnt/boot {disk_by_id}")
    write_grub_cfg(uuid, 0)
    machine.succeed("sync && umount /mnt")

    gen1_info = machine.succeed(
        f"xfs_db -r {root_part} -c 'path /nix/store' -c 'p core.format core.nextents core.forkoff u3.bmbt.level'"
    )
    print("=== Gen 1 /nix/store xfs_db ===\n" + gen1_info)
    assert "core.format = 3 (btree)" in gen1_info, gen1_info
    machine.shutdown()

    qcow2 = str(machine.state_dir / "empty0.qcow2")
    assert os.path.exists(qcow2), f"Missing disk image {qcow2}"
    boot_seabios_and_verify(qcow2, "gen1")

    # Phase 2: grow /nix/store and install Generation 2, then reboot from SeaBIOS.
    machine.start()
    machine.wait_for_unit("multi-user.target")
    machine.succeed(f"mount {root_part} /mnt")
    machine.succeed(
        "mkdir -p "
        "/mnt/nix/store/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-linux-gen2 "
        "/mnt/nix/store/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-initrd-gen2"
    )
    machine.succeed(
        "python3 -c '"
        "import os; "
        "[open(f\"/mnt/nix/store/{i:032x}-gen2-pkg-{i:05d}\", \"wb\").write(b\"b\" * 256) for i in range(3000, 18000)]"
        "'"
    )
    machine.succeed(
        f"cp {kernel_src} /mnt/nix/store/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-linux-gen2/bzImage && "
        f"cp {gen2_initrd} /mnt/nix/store/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-initrd-gen2/initrd"
    )
    write_grub_cfg(uuid, 1)
    machine.succeed("sync && umount /mnt")

    gen2_info = machine.succeed(
        f"xfs_db -r {root_part} -c 'path /nix/store' -c 'p core.format core.nextents core.forkoff u3.bmbt.level'"
    )
    print("=== Gen 2 /nix/store xfs_db ===\n" + gen2_info)
    assert "core.format = 3 (btree)" in gen2_info, gen2_info
    machine.shutdown()

    boot_seabios_and_verify(qcow2, "gen2")
  '';
}
