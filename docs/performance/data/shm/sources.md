# Source identities for measured SHM implementation stages

These names identify source payloads, not review outcomes or moving branch
heads. The Parent snapshots, Leaf traversal and Attachment lifetimes
measurements are preserved prior stages of
[PR #604](https://github.com/bitemyapp/sekka/pull/604).
A later correctness change does not retroactively qualify any prior payload.
This reconstruction record covers the six measured source payloads listed here;
the 1 January comparisons retain their original provenance in `shm.md`.

| Implementation / snapshot | Historical revision and PR context | Measurements | Source inventory |
|---|---|---|---|
| Main snapshot | [`ede121c1cacdee1efe1e1bd3c3125ccce3535f60`](https://github.com/bitemyapp/sekka/commit/ede121c1cacdee1efe1e1bd3c3125ccce3535f60), baseline used for PR #604 | `main` in each raw table | [Tree inventory](sources/main-snapshot-tree.txt.gz) |
| PR #600 | [`a8c13206c55c293cf244c5cdee22a4c1e914e0e3`](https://github.com/bitemyapp/sekka/pull/600/commits/a8c13206c55c293cf244c5cdee22a4c1e914e0e3) | `pr600` in each raw table | [Tree inventory](sources/pr600-tree.txt.gz) |
| Parent snapshots | [`ffce3aab6cd99201e7821f6818707335644a25df`](https://github.com/bitemyapp/sekka/pull/604/commits/ffce3aab6cd99201e7821f6818707335644a25df) | [72 observations](review-initial.tsv), `successor`; [mapping captures](review-initial-mappings.md), `initial` | [Tree inventory](sources/parent-snapshots-tree.txt.gz), [recorded Aizome manifest](sources/parent-snapshots-aizome.sha256) |
| Leaf traversal | [`af4dd3b81ecbfc3311d2158cd24ae00d2aed24b0`](https://github.com/bitemyapp/sekka/pull/604/commits/af4dd3b81ecbfc3311d2158cd24ae00d2aed24b0) | [72 observations](leaf-traversal.tsv), `successor` | [Tree inventory](sources/leaf-traversal-tree.txt.gz), [recorded Aizome manifest](sources/leaf-traversal-aizome.sha256) |
| Attachment lifetimes | [`c9cb7030073ef578fe8ebe5372202ba27ab19406`](https://github.com/bitemyapp/sekka/pull/604/commits/c9cb7030073ef578fe8ebe5372202ba27ab19406) | [72 observations](attachment-lifetimes.tsv), `successor` | [Tree inventory](sources/attachment-lifetimes-tree.txt.gz), [recorded Aizome manifest](sources/attachment-lifetimes-aizome.sha256) |
| Validated commits | [`3fd2b2eff582662c68783b5719e46248a3ec31ce`](https://github.com/bitemyapp/sekka/pull/604/commits/3fd2b2eff582662c68783b5719e46248a3ec31ce) | [72 observations](validated-commits.tsv), `successor`; [mapping captures](validated-commits-mappings.md), `validated` | [Tree inventory](sources/validated-commits-tree.txt.gz), [recorded Aizome manifest](sources/validated-commits-aizome.sha256) |

The Leaf traversal evidence was first recorded in documentation revision
[`e149a3a239fe2548827b3677321d8ec55de00a3d`](https://github.com/bitemyapp/sekka/pull/604/commits/e149a3a239fe2548827b3677321d8ec55de00a3d).
That is an evidence revision, distinct from its measured production source.
The renamed raw observations, CPU counters and artifact identity files are
byte-identical to that first record. Original data labels are retained;
`successor`, `initial` and legacy filenames are not claims of finality.

## Content identity and the squash merge

A squash merge changes commit identity and ancestry. Source equivalence
must therefore be checked from file contents, executable modes and symlink
targets, not from a test that a historical topic commit is an ancestor of
`main`. The PR-linked IDs above record provenance; they are not the only
way to identify the payloads.

The two 275,305-byte Aizome manifests are the exact files hashed during
the original measurements, exported from their preserved source snapshots.
Their SHA-256 digests match the corresponding artifact identity records:

- Parent snapshots: `52743b4c8d9277aa800517aa035957486edb933517d20dd99c4def8e6175ceb4`.
- Leaf traversal: `4be518c5dc449049acdcaba2bd3521199ffbdca4945b064941f9434ed0874ca2`.

They can be checked with `sha256sum --check` inside the matching extracted
Aizome source tree's repository root. They cover regular Aizome files;
use the tree inventories as well for executable modes, symlink blobs and
root workspace context such as `apps/yukimi`.

Each compressed tree inventory contains standard full-width
`git ls-tree -r --full-tree` records, with Git's pathname quoting enabled.
Blob IDs identify file or symlink contents; modes distinguish executable
files and symlinks. The inventory covers the whole repository except
`docs/performance/` and `aizome-site/src/performance.rs`. Those paths carry
the results and public-page figures, not compositor benchmark inputs;
excluding them avoids recursively hashing the provenance itself. This is
a benchmark-source identity domain, not a website-source identity claim.

The SHA-256 digests of the **decompressed inventory contents** are:

| Snapshot | Inventory content SHA-256 |
|---|---|
| Main snapshot | `a948d7a50b679b1134448a5061f31fd70bd5eb3622f00da9131bf7847093dfe3` |
| PR #600 | `6a58b5b172ac2649a4577d865fad58d6f9b3b75c6f6d5262b5f4f98616dc18e2` |
| Parent snapshots | `045abdd6519fac77f6c5e5b11fa377abfc36addeff929b8826ba2c33dcf71319` |
| Leaf traversal | `824119c4551f867e846e5d99a5a92f648b6f8105972002fa15796cfca3c0faa1` |
| Attachment lifetimes | `df5e9171c97e8bdba315b1829bd6c3e371d071d9d5a19cfaae10302c40fefd68` |
| Validated commits | `9f49a244cbda222acfad492aa146cbe2ae1b356e94fe2bbca76a01807d7ad882` |

[SHA256SUMS](sources/SHA256SUMS) also binds the exported files' actual bytes.
Reproduce an inventory from an identified Git tree using:

```sh
git -c core.quotePath=true ls-tree -r --full-tree TREE |
  awk -F '\t' '$2 !~ /^docs\/performance\// && $2 != "aizome-site/src/performance.rs"'
```

In a disposable source checkout, a restored working tree can be staged
and inspected with `TREE=$(git write-tree)`. Compare its inventory bytes
with the expected decompressed file. Equal content inventories establish
source equivalence in the declared domain even when the commit ID or
parent history differs. They do not establish that another build used the
same compiler, dependency versions, profile or resident library files;
those are recorded separately in each run's environment and artifact IDs.

Original whole-repository `git archive` hashes remain in the run identity
files. Those hashes include archive metadata and are not a substitute for
content comparison after a squash merge.

## Restoring prior source payloads

The Leaf traversal payload is also a compact reconstruction base. These
standard Git patches cover the complete declared identity domain, including
outside-Aizome workspace files; they are not limited to changed compositor
functions:

| Verified starting payload | Restored payload | Patch |
|---|---|---|
| Leaf traversal | Parent snapshots | [Direct content patch](sources/leaf-to-parent-snapshots.patch) |
| Leaf traversal | Main snapshot | [Compressed direct content patch](sources/leaf-to-main.patch.gz) |
| Leaf traversal | PR #600 | [Compressed direct content patch](sources/leaf-to-pr600.patch.gz) |

Start in a disposable source checkout whose staged content inventory
matches Leaf traversal. Apply the appropriate patch with `git apply --index`
(use `gzip -cd` for a compressed patch), then compare `git write-tree`'s
inventory against the target record. This uses file contents and modes;
it does not require a historical target commit object, parent relationship
or branch name. The excluded results and page-figure paths stay outside
this equivalence claim.

The [reconstruction check](sources/leaf-reconstruction.log) replayed all
three patches from the preserved Leaf traversal archive into a disposable
Git index. Every target's complete declared inventory matched, and the
Parent snapshots regular-file manifest passed in full. No compiler,
compositor, benchmark or Git commit was invoked during that check.

The patch hashes are included in [SHA256SUMS](sources/SHA256SUMS). A newer
measured implementation needs its own recorded source inventory and a
verified bridge to this base before it can serve as a squash-safe starting
payload for the entire chain.

## Attachment-lifetimes reconstruction anchor

The Attachment lifetimes stage includes the backend-aware weak identity
fork, borrowed registry lookup, lazy explicit-sync cache and separate dev
crate. Its frozen production source is the full PR-linked revision above;
the label identifies that implementation payload rather than a review
outcome. Its 280,257-byte Aizome content manifest has SHA-256
`1dcc4c9a69ac02348ee8f705f770714244a978a44fa05b66f1d362060e3796ac`.

The [direct bridge to Leaf traversal](sources/lifetimes-to-leaf.patch.gz)
completes the reconstruction chain. Starting with a checkout whose staged
inventory matches Attachment lifetimes, apply this bridge with
`gzip -cd ... | git apply --index`, verify the Leaf traversal inventory,
then use the target patch in the table above. This reconstructs either
prior ownership stage or either baseline without historical commit objects.

The [complete replay record](sources/lifetimes-reconstruction.log) began
with the archived frozen source in a new disposable Git repository. It
matched the frozen inventory and regular-file manifest, matched the bridge
against both Leaf traversal records, and restored all three remaining
target inventories. That repository contained no historical commit objects
and no commit was created. No compiler, compositor or benchmark was invoked.

After the required squash merge, compare the published tree's declared
inventory with Attachment lifetimes. Equal contents, modes and symlink
blobs establish equivalence in this domain despite a different commit ID
and parent history. If the inventory differs, do not infer equivalence from
ancestry or a stage label; identify and restore the recorded payload first.
The public-page figures and evidence remain outside this runtime-source
identity domain and are validated separately.

## Validated-commits reconstruction anchor

The Validated commits stage adds attachment-specific early DMA import for
copied-SHM parents and validates explicit points before preparing ownership.
Its source also models retained counts and rejected-commit silence in the
typestate crate. The frozen revision above includes the subsequent test
diagnostic hygiene. Its 280,526-byte Aizome manifest has SHA-256
`02fa42f2ed8e4cfab40e7c66032b72349f3d65e4a231e4773d535e3261418032`.

The reconstruction chain starts with the
[direct bridge to Attachment lifetimes](sources/validated-to-lifetimes.patch.gz).
Then use the Attachment lifetimes bridge and Leaf traversal patches above.
The [complete replay record](sources/validated-reconstruction.log) verified
all six measured/baseline inventories in a new repository without historical
commit objects. The new Aizome regular-file manifest also passed. No compiler,
compositor, benchmark or Git commit was invoked during that replay.

After the squash merge, compare the published tree with the Validated
commits inventory before replaying the chain. This proves equivalence in
the declared source domain without assuming a main-branch ancestor.
