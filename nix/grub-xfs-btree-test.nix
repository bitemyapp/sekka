# Regression check for Sekka issue #520 / GRUB 2.14 fs/xfs.c B-tree bounds.
# Verifies:
# 1. Installed systems and live media evaluate to the patched grub2/grub2_efi.
# 2. The size validators accept exact limits and reject inconsistent geometry.
# 3. Patched grub-fstest reads files out of B-tree /nix/store directories on
#    default mkfs.xfs (parent=1, exchange=1, nrext64=1, forkoff!=0),
#    compat mkfs.xfs (forkoff=0), and height-2 B-trees (u3.bmbt.level=2).
# 4. Corrupted B-tree root numrecs, interior node numrecs, leaf node numrecs,
#    and inline XFS_INODE_FORMAT_EXT nextents are still rejected.
{
  pkgs,
  installer,
  installed,
  patchedGrub,
  patchedGrubEfi,
}:
assert patchedGrub.outPath != pkgs.grub2.outPath;
assert patchedGrubEfi.outPath != pkgs.grub2_efi.outPath;
assert installed.pkgs.grub2.outPath == patchedGrub.outPath;
assert installed.pkgs.grub2_efi.outPath == patchedGrubEfi.outPath;
assert installer.pkgs.grub2.outPath == patchedGrub.outPath;
assert installer.pkgs.grub2_efi.outPath == patchedGrubEfi.outPath;
pkgs.runCommandCC "sekka-grub-xfs-btree-test"
  {
    nativeBuildInputs = [
      patchedGrub
      pkgs.patch
      pkgs.xfsprogs
      pkgs.python3
    ];
  }
  ''
    # Exercise the compiled reader's size arithmetic without parsing a disk.
    mkdir -p include/grub
    install -Dm644 ${patchedGrub.src}/grub-core/fs/xfs.c grub-core/fs/xfs.c
    patch -p1 < ${./patches/grub-xfs-btree-bounds.patch}
    cat > check-geometry.c <<'C'
    #include <assert.h>
    #include <grub/xfs_geometry.h>

    int main(void)
    {
        unsigned int bytes;

        assert(grub_xfs_valid_geometry(512, 9, 8, 1));
        assert(grub_xfs_valid_geometry(4096, 12, 9, 3));
        assert(grub_xfs_valid_geometry(65536, 16, 11, 5));
        assert(!grub_xfs_valid_geometry(2048, 12, 9, 3));
        assert(!grub_xfs_valid_geometry(4096, 12, 7, 5));
        assert(!grub_xfs_valid_geometry(4096, 12, 12, 0));
        assert(!grub_xfs_valid_geometry(4096, 12, 9, 4));

        /* Both inode cores, then data forks with a separate attribute fork. */
        assert(grub_xfs_data_fork_size(256, 100, 0, &bytes) && bytes == 156);
        assert(grub_xfs_data_fork_size(512, 176, 0, &bytes) && bytes == 336);
        assert(grub_xfs_data_fork_size(256, 100, 18, &bytes) && bytes == 144);
        assert(!grub_xfs_data_fork_size(256, 100, 19, &bytes));
        assert(grub_xfs_data_fork_size(512, 176, 2, &bytes) && bytes == 16);
        assert(grub_xfs_data_fork_size(512, 176, 41, &bytes) && bytes == 328);
        assert(!grub_xfs_data_fork_size(512, 176, 42, &bytes));
        assert(!grub_xfs_data_fork_size(512, 176, 43, &bytes));
        return 0;
    }
    C
    $CC -Iinclude -std=c11 -Wall -Wextra -Werror check-geometry.c -o check-geometry
    ./check-geometry

        python3 - <<'PYEOF'
    import os
    import shutil
    import subprocess
    import tempfile

    def run(cmd, check=True):
        r = subprocess.run(cmd, text=True, capture_output=True)
        if check and r.returncode != 0:
            raise RuntimeError(
                f"command failed ({r.returncode}): {cmd}\nstdout:\n{r.stdout}\nstderr:\n{r.stderr}"
            )
        return r

    def inspect(img, path):
        r = run([
            "xfs_db", "-r", img,
            "-c", f"path {path}",
            "-c", "p core.format core.nextents core.forkoff u3.bmbt.level u3.bmbt.numrecs",
        ])
        fields = {}
        for line in r.stdout.splitlines():
            if " = " in line:
                k, v = line.split(" = ", 1)
                fields[k.strip()] = v.strip()
        return fields

    def write_proto(proto_path, n_entries, tiny_path, payload_path):
        with open(proto_path, "w", encoding="utf-8") as f:
            f.write("dummy\n0 0\nd--755 0 0\n nix d--755 0 0\n  store d--755 0 0\n")
            for i in range(n_entries):
                f.write(f"   {i:032x}-sekka-store-entry-{i:05d} ---644 0 0 {tiny_path}\n")
            f.write(f"   zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-initrd ---644 0 0 {payload_path}\n")
            f.write("  $\n $\n$\n")

    with tempfile.TemporaryDirectory() as tmp:
        payload = os.path.join(tmp, "initrd.bin")
        with open(payload, "wb") as f:
            # Deterministic 64 KiB payload spanning multiple XFS blocks.
            f.write(bytes((i * 37 + 13) & 0xFF for i in range(65536)))
        tiny = os.path.join(tmp, "tiny.bin")
        with open(tiny, "wb") as f:
            f.write(b"sekka" * 400)

        proto_l1 = os.path.join(tmp, "l1.proto")
        write_proto(proto_l1, 2500, tiny, payload)

        # 1. Default mkfs.xfs (parent=1, exchange=1, nrext64=1): forkoff != 0, level = 1.
        img_default = os.path.join(tmp, "default.img")
        run(["mkfs.xfs", "-q", "-d", f"file=1,name={img_default},size=320m", "-p", proto_l1])
        info = inspect(img_default, "/nix/store")
        assert info["core.format"].startswith("3 "), info
        assert int(info["core.forkoff"]) > 0, info
        assert int(info["u3.bmbt.level"]) == 1, info
        run(["grub-fstest", img_default, "cmp", "/nix/store/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-initrd", payload])

        # 2. Compat mkfs.xfs (parent=0, exchange=0, nrext64=0): forkoff == 0, level = 1.
        img_compat = os.path.join(tmp, "compat.img")
        run([
            "mkfs.xfs", "-q",
            "-n", "parent=0", "-i", "exchange=0", "-i", "nrext64=0",
            "-d", f"file=1,name={img_compat},size=320m", "-p", proto_l1,
        ])
        info = inspect(img_compat, "/nix/store")
        assert info["core.format"].startswith("3 "), info
        assert int(info["core.forkoff"]) == 0, info
        assert int(info["u3.bmbt.level"]) == 1, info
        run(["grub-fstest", img_compat, "cmp", "/nix/store/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-initrd", payload])

        # 3. Height-2 B-tree (u3.bmbt.level == 2): exercises interior B-tree node traversal.
        proto_l2 = os.path.join(tmp, "l2.proto")
        write_proto(proto_l2, 32000, tiny, payload)
        img_l2 = os.path.join(tmp, "level2.img")
        run(["mkfs.xfs", "-q", "-b", "size=1024", "-d", f"file=1,name={img_l2},size=320m", "-p", proto_l2])
        info = inspect(img_l2, "/nix/store")
        assert info["core.format"].startswith("3 "), info
        assert int(info["u3.bmbt.level"]) == 2, info
        run(["grub-fstest", img_l2, "cmp", "/nix/store/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-initrd", payload])

        # 4a. Negative check: corrupted root u3.bmbt.numrecs must still be rejected.
        img_bad_root = os.path.join(tmp, "bad_root.img")
        shutil.copyfile(img_default, img_bad_root)
        run(["xfs_db", "-x", img_bad_root, "-c", "path /nix/store", "-c", "write -c u3.bmbt.numrecs 255"])
        r = run(["grub-fstest", img_bad_root, "cmp", "/nix/store/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-initrd", payload], check=False)
        assert r.returncode != 0 and "invalid number of XFS root keys" in r.stderr, (r.returncode, r.stderr)

        # 4b. Negative check: corrupted interior B-tree node numrecs must be rejected.
        img_bad_interior = os.path.join(tmp, "bad_interior.img")
        shutil.copyfile(img_l2, img_bad_interior)
        run([
            "xfs_db", "-x", img_bad_interior,
            "-c", "path /nix/store",
            "-c", "addr u3.bmbt.ptrs[1]",
            "-c", "write -c numrecs 4096",
        ])
        r = run(["grub-fstest", img_bad_interior, "cmp", "/nix/store/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-initrd", payload], check=False)
        assert r.returncode != 0 and "invalid number of XFS root keys" in r.stderr, (r.returncode, r.stderr)

        # 4c. Negative check: corrupted B-tree leaf node numrecs must be rejected.
        img_bad_leaf = os.path.join(tmp, "bad_leaf.img")
        shutil.copyfile(img_default, img_bad_leaf)
        run([
            "xfs_db", "-x", img_bad_leaf,
            "-c", "path /nix/store",
            "-c", "addr u3.bmbt.ptrs[1]",
            "-c", "write -c numrecs 4096",
        ])
        r = run(["grub-fstest", img_bad_leaf, "cmp", "/nix/store/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-initrd", payload], check=False)
        assert r.returncode != 0 and "invalid number of XFS extents" in r.stderr, (r.returncode, r.stderr)

        # 4d. Negative check: corrupted XFS_INODE_FORMAT_EXT core.nextents must be rejected.
        img_bad_ext = os.path.join(tmp, "bad_ext.img")
        shutil.copyfile(img_default, img_bad_ext)
        run([
            "xfs_db", "-x", img_bad_ext,
            "-c", "path /nix/store/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-initrd",
            "-c", "write -c core.nextents 255",
        ])
        r = run(["grub-fstest", img_bad_ext, "cmp", "/nix/store/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz-initrd", payload], check=False)
        assert r.returncode != 0 and "invalid number of XFS extents" in r.stderr, (r.returncode, r.stderr)

    print("All GRUB XFS B-tree positive and negative bounds checks passed.")
    PYEOF
        touch $out
  ''
