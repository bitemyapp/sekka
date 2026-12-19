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

Path lookup starts at the root inode in `data->diropen`.
`iterate_dir_call_hook()` allocates a separate inode for each child it visits.
After lookup, `grub_xfs_open()` copies the selected file inode back into
`data->diropen`. During the lookup, the keys for a directory such as
`/nix/store` can therefore lie outside `node->data`. External B-tree blocks
also have a separate allocation, `leaf`.

Whenever a B-tree inode (such as `/nix/store` on an XFS root filesystem) or an
interior B-tree block is allocated at a higher address than `node->data`,
`keys_end > data_end` triggers spuriously and `grub_xfs_read_block()` fails with
`invalid number of XFS root keys`. The same bug makes the `XFS_INODE_FORMAT_EXT`
check compare against `node->data->data_size` rather than the inode's own buffer
size, and leaves B-tree child pointers (`recoffset`) and leaf extent arrays
unchecked.

## What it did in Sekka

On the legacy BIOS system in issue #520, GRUB read the kernel and initrd from
an unencrypted XFS root. When the keys for the `/nix/store` directory landed
beyond GRUB's calculated limit, opening the initrd failed with this error.

```text
error: fs/xfs.c:grub_xfs_read_block:622:invalid number of XFS root keys.
```

Linux then boots without an initramfs and panics with
`VFS: Unable to mount root fs on "" or unknown-block(0,0)`.

## The fix

The inode's data fork contains either an inline extent array or the B-tree
root. Its usable space starts after the version-specific inode core. When an
attribute fork is present, its offset marks the end of the data fork.
Otherwise the data fork extends to the end of the inode.

The reader checks inline extents against that space. For a B-tree root it
checks the header, keys, and child pointers. At mount time GRUB verifies that
the block size agrees with its logarithm and that the inodes fit in the block.
This guarantees room for the external B-tree header before it reads the
record count. It then checks the keys and child pointers of an interior block
or the extents of a leaf against the remaining bytes.

## Testing

- `checks.x86_64-linux.grub-xfs-btree` checks the reader's size calculations
  at the inode and block boundaries. It verifies that patched `grub-fstest` reads
  files out of B-tree `/nix/store` directories on default `mkfs.xfs`
  (`forkoff > 0`, `level = 1`), compat `mkfs.xfs` (`forkoff = 0`, `level = 1`),
  and height-2 B-trees (`level = 2`), and verifies corrupted root `numrecs`,
  interior node `numrecs`, leaf `numrecs`, and `XFS_INODE_FORMAT_EXT`
  `core.nextents` are still rejected.
- `checks.x86_64-linux.grub-xfs-btree-vm` installs a minimal NixOS generation
  with stock GRUB on a disposable BIOS/GPT disk. It boots from the XFS root
  under SeaBIOS with a second disk occupying the old kernel device name.
  The test checks that a different filesystem mounted at `/boot` stops
  activation. It restores the correct mount, activates the next generation
  with `switch-to-configuration boot`, and verifies that the second disk
  is byte-for-byte unchanged. The test checks the new package path in
  `/boot/grub/state`, compares the installed XFS module with the packaged one,
  and confirms that the embedded BIOS boot image changed. Each initrd
  writes its generation to `/run` before switching to the installed system.
  Userspace must find the matching marker before reporting success. Both
  generations must power off without a kernel panic.
- `checks.x86_64-linux.grub-xfs-btree-heap-vm` exercises the original
  fragmented-heap case under SeaBIOS on a separate, smaller XFS disk. A large
  `/nix/store` directory uses a B-tree, and GRUB must read the target initrd
  from it. The initrd prints a marker and powers off. Whether stock GRUB
  rejects this directory depends on its heap layout. The failing stock
  control was observed on `wx-workstation`.
