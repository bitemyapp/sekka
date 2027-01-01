# GRUB

Legacy BIOS installations boot through GRUB 2.14 (`grub2` in Nixpkgs). On
installations with an XFS root filesystem and no separate `/boot` partition,
GRUB reads the kernel and initrd directly from `/nix/store`. Once `/nix/store`
grows into XFS B-tree directory format (`core.format = 3`), GRUB 2.14's bounds
check in `grub_xfs_read_block()` rejects valid B-tree inodes whenever the
inode's `grub_malloc()` buffer lies at a higher address than `node->data`.

Sekka builds Nixpkgs' GRUB 2.14 with a fix from
[`nix/patches/grub-xfs-btree-bounds.patch`](../../../nix/patches/grub-xfs-btree-bounds.patch)
via `nix/overlays/grub.nix` and `modules/grub-fixes.nix`:

| Sekka's patch | Upstream version | Status, 2026-12-11 |
| --- | --- | --- |
| [xfs-btree-bounds](xfs-btree-bounds.md) | [xfs-btree-bounds.patch](xfs-btree-bounds.patch), one commit | Not yet submitted to `grub-devel`; affects GRUB 2.14 and upstream `master` |

## When Sekka's copy goes

Remove `nix/patches/grub-xfs-btree-bounds.patch`, `nix/overlays/grub.nix`,
`modules/grub-fixes.nix`, their imports, and the `grub2` cache publication root
once Nixpkgs ships a GRUB release that fixes `grub_xfs_read_block()`. Keep
`checks.x86_64-linux.grub-xfs-btree`, `checks.x86_64-linux.grub-xfs-btree-vm`,
and `checks.x86_64-linux.grub-xfs-btree-heap-vm` as regression tests.
Remove the local patch step from the geometry test and
adapt it to the upstream implementation. Drop the assertions about a distinct
patched output and the patch count in `overlay-contracts`. The filesystem and
boot tests should then use the GRUB package that NixOS installs.
