# GRUB 2.14 (upstream commit 6ccc77b59) checks XFS B-tree keys and inline
# extents against node->data + node->data->data_size, even though only the root
# directory inode lives inside node->data; every other inode (such as a B-tree
# /nix/store directory) and every interior B-tree block lives in its own
# grub_malloc() buffer. On legacy BIOS installs with XFS root, that unrelated
# pointer comparison rejects valid B-tree inodes with
# "invalid number of XFS root keys" and prevents GRUB from loading the initrd.
#
# Applying the patch with overrideAttrs keeps grub2.override intact so
# grub2_efi inherits the same fix. Drop this overlay when Nixpkgs ships a GRUB
# release that fixes grub_xfs_read_block().
final: prev: {
  grub2 = prev.grub2.overrideAttrs (old: {
    patches = (old.patches or [ ]) ++ [
      ../patches/grub-xfs-btree-bounds.patch
    ];
  });
}
