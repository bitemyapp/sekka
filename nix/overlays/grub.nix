# GRUB 2.14 (upstream commit 6ccc77b59) bounds XFS B-tree keys and inline
# extents against the mount's allocation. That allocation holds the root
# inode at mount time and a copy of the file inode once opened. During path
# lookup, child inodes and external B-tree blocks occupy separate buffers.
# On legacy BIOS installs with XFS root, GRUB can reject a valid /nix/store
# inode with "invalid number of XFS root keys" and fail to load the initrd.
#
# Applying the patch with overrideAttrs keeps grub2.override intact so
# grub2_efi inherits the same fix. Drop this overlay when Nixpkgs ships a GRUB
# release that fixes grub_xfs_read_block().
final: prev: {
  grub2 = prev.grub2.overrideAttrs (
    old:
    let
      xfsPatch = ../patches/grub-xfs-btree-bounds.patch;
      patches = old.patches or [ ];
    in
    {
      patches = patches ++ final.lib.optional (!(builtins.elem xfsPatch patches)) xfsPatch;
    }
  );
}
