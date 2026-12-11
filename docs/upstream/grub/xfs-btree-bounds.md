# GRUB: XFS B-tree and inline-extent bounds checks compare against `node->data`

| | |
| --- | --- |
| Sekka's copy | [`grub-xfs-btree-bounds.patch`](../../../nix/patches/grub-xfs-btree-bounds.patch), for GRUB 2.14 |
| Upstream version | [xfs-btree-bounds.patch](xfs-btree-bounds.patch), for GRUB 2.14 (`grub-2.14`) |
| Status | Ready to submit to `grub-devel`; affects GRUB 2.14 and upstream `master` (2026-12-11) |
| Sekka issue | [bitemyapp/sekka#520](https://github.com/bitemyapp/sekka/issues/520) |

## What goes wrong

Upstream GRUB commit `6ccc77b59d16` ("fs/xfs: Fix out-of-bounds read") added two
bounds checks in `grub_xfs_read_block()` (`grub-core/fs/xfs.c`):

1. In the `XFS_INODE_FORMAT_BTREE` loop, it checks
   `keys + nrec * sizeof(grub_uint64_t) > node->data + node->data->data_size`.
2. In the `XFS_INODE_FORMAT_EXT` branch, it checks
   `node->data + nrec * sizeof(struct grub_xfs_extent) > node->data + node->data->data_size`.

Only the root directory inode (`data->diropen`) lives inside `node->data`. Every
other directory or file inode is allocated separately via
`grub_malloc(grub_xfs_fshelp_size(data) + 1)` in `iterate_dir_call_hook()`, and
every interior B-tree node on subsequent loop iterations lives in the separately
allocated `leaf = grub_malloc(node->data->bsize)` buffer. Comparing `keys`
against `node->data + node->data->data_size` therefore compares pointers from
unrelated heap allocations.

Whenever a B-tree inode (such as `/nix/store` on an XFS root filesystem) or an
interior B-tree block is allocated at a higher address than `node->data`,
`keys_end > data_end` triggers spuriously and `grub_xfs_read_block()` fails with
`invalid number of XFS root keys`. The same bug makes the `XFS_INODE_FORMAT_EXT`
check compare against `node->data->data_size` rather than the inode's own buffer
size, and leaves B-tree child pointers (`recoffset`) and leaf extent arrays
unchecked.

## What it did in Sekka

On legacy BIOS Sekka installs with an unencrypted XFS root and no separate
`/boot`, `/nix/store` already enters XFS B-tree format (`core.format = 3`) on
Generation 1 and grows further on Generation 2. When GRUB's `i386-pc` heap
places the `/nix/store` `fdiro` allocation above `node->data` (reproduced in
SeaBIOS QEMU KVM on both default `mkfs.xfs` `parent=1,exchange=1,nrext64=1` and
compat `parent=0,exchange=0,nrext64=0` filesystems), GRUB fails to open the
initrd with:

```text
error: fs/xfs.c:grub_xfs_read_block:622:invalid number of XFS root keys.
```

Linux then boots without an initramfs and panics with
`VFS: Unable to mount root fs on "" or unknown-block(0,0)`.

## The fix

Validate every array in `grub_xfs_read_block()` against the buffer it actually
lives in:

- Root B-tree keys and child pointers (`recoffset >= 0`, `nrec <= recoffset`,
  `(nrec + recoffset) * sizeof(grub_uint64_t)`): validate against
  `&node->inode + grub_xfs_inode_size(node->data)`, and check
  `keys <= data_end` before dereferencing `root->numrecs`.
- Interior B-tree keys and child pointers on subsequent loop iterations:
  validate against `leaf + node->data->bsize`.
- Leaf extent array after exiting `while (leaf->level)`: validate
  `nrec * sizeof(struct grub_xfs_extent)` against `leaf + node->data->bsize`.
- Inline `XFS_INODE_FORMAT_EXT` extent array: validate
  `exts + nrec * sizeof(struct grub_xfs_extent)` against
  `&node->inode + grub_xfs_inode_size(node->data)`.

## Testing

- `checks.x86_64-linux.grub-xfs-btree`: verifies patched `grub-fstest` reads
  files out of B-tree `/nix/store` directories on default `mkfs.xfs`
  (`forkoff > 0`, `level = 1`), compat `mkfs.xfs` (`forkoff = 0`, `level = 1`),
  and height-2 B-trees (`level = 2`), and verifies corrupted root `numrecs`,
  interior node `numrecs`, leaf `numrecs`, and `XFS_INODE_FORMAT_EXT`
  `core.nextents` are still rejected.
- `checks.x86_64-linux.grub-xfs-btree-vm`: formats a GPT disk (`bios_grub` +
  default `mkfs.xfs` root), runs real `grub-install --target=i386-pc`, and
  boots both Generation 1 and Generation 2 kernels and initrds directly under
  SeaBIOS QEMU KVM.
