# Source identities for measured SHM implementation stages

These names identify source payloads, not review outcomes or moving branch
heads. The Parent snapshots, Leaf traversal, Attachment lifetimes, Validated commits,
Applied trees, Borrowed surface keys, Rejected attachments, Lifecycle and traversal, Native wakeups, and Lifetime cleanup
measurements are preserved prior stages of
[PR #604](https://github.com/bitemyapp/sekka/pull/604).
A later correctness change does not retroactively qualify any prior payload.
This reconstruction record covers the fourteen distinct measured/baseline source payloads listed here;
the 1 January comparisons retain their original provenance in `shm.md`.

| Implementation / snapshot | Historical revision and PR context | Measurements | Source inventory |
|---|---|---|---|
| Main snapshot | [`ede121c1cacdee1efe1e1bd3c3125ccce3535f60`](https://github.com/bitemyapp/sekka/commit/ede121c1cacdee1efe1e1bd3c3125ccce3535f60), baseline used for PR #604 | `main` in the historical tables through Rejected attachments; original build source of current reused Main ELFs | [Tree inventory](sources/main-snapshot-tree.txt.gz) |
| PR #600 | [`a8c13206c55c293cf244c5cdee22a4c1e914e0e3`](https://github.com/bitemyapp/sekka/pull/600/commits/a8c13206c55c293cf244c5cdee22a4c1e914e0e3) | `pr600` in each raw table | [Tree inventory](sources/pr600-tree.txt.gz) |
| Parent snapshots | [`ffce3aab6cd99201e7821f6818707335644a25df`](https://github.com/bitemyapp/sekka/pull/604/commits/ffce3aab6cd99201e7821f6818707335644a25df) | [72 observations](review-initial.tsv), `successor`; [mapping captures](review-initial-mappings.md), `initial` | [Tree inventory](sources/parent-snapshots-tree.txt.gz), [recorded Aizome manifest](sources/parent-snapshots-aizome.sha256) |
| Leaf traversal | [`af4dd3b81ecbfc3311d2158cd24ae00d2aed24b0`](https://github.com/bitemyapp/sekka/pull/604/commits/af4dd3b81ecbfc3311d2158cd24ae00d2aed24b0) | [72 observations](leaf-traversal.tsv), `successor` | [Tree inventory](sources/leaf-traversal-tree.txt.gz), [recorded Aizome manifest](sources/leaf-traversal-aizome.sha256) |
| Attachment lifetimes | [`c9cb7030073ef578fe8ebe5372202ba27ab19406`](https://github.com/bitemyapp/sekka/pull/604/commits/c9cb7030073ef578fe8ebe5372202ba27ab19406) | [72 observations](attachment-lifetimes.tsv), `successor` | [Tree inventory](sources/attachment-lifetimes-tree.txt.gz), [recorded Aizome manifest](sources/attachment-lifetimes-aizome.sha256) |
| Validated commits | [`3fd2b2eff582662c68783b5719e46248a3ec31ce`](https://github.com/bitemyapp/sekka/pull/604/commits/3fd2b2eff582662c68783b5719e46248a3ec31ce) | [72 observations](validated-commits.tsv), `successor`; [mapping captures](validated-commits-mappings.md), `validated` | [Tree inventory](sources/validated-commits-tree.txt.gz), [recorded Aizome manifest](sources/validated-commits-aizome.sha256) |
| Applied trees | [`52e9a884f3baef1ae466f64700137c2f65ada745`](https://github.com/bitemyapp/sekka/pull/604/commits/52e9a884f3baef1ae466f64700137c2f65ada745) | [72 observations](applied-trees.tsv), `successor` | [Tree inventory](sources/applied-trees-tree.txt.gz), [recorded Aizome manifest](sources/applied-trees-aizome.sha256) |
| Borrowed surface keys | [`09174ba15ba162aa5d3e0b9de654ac8b69f61045`](https://github.com/bitemyapp/sekka/pull/604/commits/09174ba15ba162aa5d3e0b9de654ac8b69f61045) | [72 observations](surface-keys.tsv), `successor` | [Tree inventory](sources/surface-keys-tree.txt.gz), [recorded Aizome manifest](sources/surface-keys-aizome.sha256) |
| Rejected attachments | [`81a21f63af3372e9a844c29cde669a9d9090ece9`](https://github.com/bitemyapp/sekka/pull/604/commits/81a21f63af3372e9a844c29cde669a9d9090ece9) | [72 observations](rejected-attachments.tsv), `successor` | [Tree inventory](sources/rejected-attachments-tree.txt.gz), [recorded Aizome manifest](sources/rejected-attachments-aizome.sha256) |
| Lifecycle and traversal | [`f5332e636ad0e9d11814053810def8e1fe85e10e`](https://github.com/bitemyapp/sekka/pull/604/commits/f5332e636ad0e9d11814053810def8e1fe85e10e) | [72 observations](lifecycle-traversal.tsv), `successor` | [Tree inventory](sources/lifecycle-traversal-tree.txt.gz), [recorded Aizome manifest](sources/lifecycle-traversal-aizome.sha256) |
| Native wakeups | [`006ae25535069dad3ca0fc553d44c7595586c170`](https://github.com/bitemyapp/sekka/pull/604/commits/006ae25535069dad3ca0fc553d44c7595586c170) | [72 observations](native-wakeups.tsv), `successor` | [Tree inventory](sources/native-wakeups-tree.txt.gz), [recorded Aizome manifest](sources/native-wakeups-aizome.sha256) |
| Lifetime cleanup | [`ed9d779be6df4165330cbcd6676218fb698a1b42`](https://github.com/bitemyapp/sekka/pull/604/commits/ed9d779be6df4165330cbcd6676218fb698a1b42) | [72 observations](lifetime-cleanup.tsv), `successor` | [Tree inventory](sources/lifetime-cleanup-tree.txt.gz), [recorded Aizome manifest](sources/lifetime-cleanup-aizome.sha256) |
| Image lifetimes | [`3a52060ad518a055d60ce757430f9c48a2519004`](https://github.com/bitemyapp/sekka/pull/604/commits/3a52060ad518a055d60ce757430f9c48a2519004) | [72 observations](image-lifetimes.tsv), `successor` | [Tree inventory](sources/image-lifetimes-tree.txt.gz), [recorded Aizome manifest](sources/image-lifetimes-aizome.sha256) |
| Main snapshot (updated root lock) | [`e756c762deaac48052273be633d3d324e5b658f4`](https://github.com/bitemyapp/sekka/commit/e756c762deaac48052273be633d3d324e5b658f4) | `main` in [Lifecycle and traversal](lifecycle-traversal.tsv), [Native wakeups](native-wakeups.tsv), [Lifetime cleanup](lifetime-cleanup.tsv) and [Image lifetimes](image-lifetimes.tsv); [original-ELF source/environment binding](lifecycle-traversal-baseline-binding.txt) | [Tree inventory](sources/main-e756-tree.txt.gz) |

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
| Applied trees | `49a24098618e2c37484185ddf7697326657f5a1f12d5365b91cc6de80531415e` |
| Borrowed surface keys | `f69a91aab93500d143123aa2badb81bbbde9c352967ea745670f884c5b174d11` |
| Rejected attachments | `e2c6b7c0e22bbeeb5009e2a53be3bc4a62073805670ceb50ba2a053ad0d3bebe` |
| Lifecycle and traversal | `269508a4514bad5357e2603cfb49c217cf6e918b96226d5358c6cfeae7cbeccd` |
| Native wakeups | `39d63adacaecda962bf7b24b891d127bd2d5b78a8a1ad21e517ce13264a8a415` |
| Lifetime cleanup | `bc70b9dc7e6f4e1aa77a79edb965dd4ac34a2436ea2158889319c1fc8977edd5` |
| Image lifetimes | `6f3ccccf2dea438b5e99489a8d66e8cc8bc497699ce5fd8c7820ffe7b0b6f498` |
| Main snapshot (updated root lock) | `ec9d318948e1e11fcc2d5809f2d7d3981584affd6da5fc18a6c7aba4a7fba1ec` |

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

## Applied-trees reconstruction anchor

The Applied trees stage tracks which descendant states were actually applied
before compositor callbacks, keeps the live subsurface-role identity through
orphaning, and wakes blocked transactions through a lazily installed hook.
Its frozen production source is the full PR-linked revision above. The
280,526-byte Aizome manifest has SHA-256
`accc8c64f6be10503d09d91a9e9fd4b9774585f870fcc32b74b2896d2338896d`.

The [direct bridge to Validated commits](sources/applied-to-validated.patch.gz)
connects this measured source to the existing measured chain without adding
intervening unmeasured source payloads. The
[complete replay record](sources/applied-reconstruction.log) verified all seven
measured/baseline inventories and every recorded Aizome manifest in a new
repository without historical commit objects or any newly created commit.
No compiler, compositor or benchmark was invoked during that replay.

Run the [replay helper](reconstruct-sources.py) with an archive of the identified
Applied trees source to reproduce the check:

```sh
python3 docs/performance/data/shm/reconstruct-sources.py applied-trees-source.tar
```

After a squash merge, compare the published tree's declared inventory with
Applied trees before replaying the chain. Equal contents, modes and symlink
blobs identify this payload independently of the published commit ID or parent
history. The evidence and public-page figures remain outside this runtime-source
identity domain and are validated separately.

## Borrowed-surface-keys reconstruction anchor

The Borrowed surface keys stage uses a temporary borrowed surface key when
looking up applied descendant coverage, avoiding a weak backend clone/drop
at each covered node. It retains Applied trees' callback, role-identity and
transaction-wake behavior without adding stored metadata. Its frozen source
is the full PR-linked revision above. The 280,526-byte Aizome manifest has
SHA-256 `2629f0b49b99510c6da565f581fbda9487ddb91beb987b2f38e217a7aeb022b7`.

The [direct bridge to Applied trees](sources/surface-keys-to-applied.patch.gz)
extends the measured reconstruction chain. The
[complete replay record](sources/surface-keys-reconstruction.log) verified all
eight measured/baseline inventories and every recorded Aizome manifest in a
new repository with no historical commit objects or new commit. This bridge
adds no intervening unmeasured source payload. No compiler, compositor or
benchmark was invoked during the replay.

The [replay helper](reconstruct-sources.py) recognizes an archive matching
Borrowed surface keys or Applied trees and verifies the applicable complete
chain. Its [validation receipt](replay-helper-validation.txt) records default
and optimized-Python replays, failing hash/tree controls under `python -O`,
and an owned poisoned-Git-environment control. Explicit identity failures
remain active under optimization. Git calls discard inherited `GIT_*`
settings, disable system/global configuration, attributes, hooks and
templates, and initialize a fresh SHA-1 repository. The outside owned
control repository, index and refs remained byte-identical.

After a squash merge, compare the published tree's declared inventory
with Borrowed surface keys before replaying. Equal contents, modes and symlink
blobs identify this payload independently of commit ID or ancestry; evidence
and public-page figures are validated separately outside that domain.

## Rejected-attachments reconstruction anchor

The Rejected attachments stage retires explicit points owned by a replaced
attachment even when the incoming commit is rejected, and uses Smithay's surface
liveness tracker during orphan cleanup. Its frozen source is the full PR-linked revision
above. The 280,526-byte Aizome manifest has SHA-256
`97e39e03e51e606cc45789c253f03bca9fbd0e94dbbf4006714ecdd2cabf8e40`.

The [direct bridge to Borrowed surface keys](sources/rejected-to-surface-keys.patch.gz)
adds this measured source to the existing eight-payload chain. The
[complete replay record](sources/rejected-reconstruction.log) verifies all nine
measured/baseline inventories and every recorded Aizome manifest without
historical commit objects or any newly created commit. No intervening unmeasured
source payload, compiler, compositor or benchmark is used during that replay.

The [replay helper](reconstruct-sources.py) also recognizes this inventory and
restores the entire chain. Its [fresh validation receipt](rejected-attachments-validation.txt)
records default and optimized-Python replays, owned poisoned-Git-environment
controls, and failing hash/tree controls under `python -O`. Source and identity
verifiers use explicit failures and raw symlink-target equality; their positive
and owned negative controls are recorded in the same receipt.

After a squash merge, compare the published tree's declared inventory with
Rejected attachments before replaying. Equal contents, executable modes and
symlink blobs establish source equivalence independently of commit ID or parent
history. Evidence and public-page figures remain outside this source domain.


## Lifecycle-and-traversal reconstruction anchor

This source combines protocol/helper lifecycle corrections, weak role handles resolved through one validating backend lookup, and FIFO capacity reclamation after quiet
periods. Its full frozen revision is the PR-linked source above. Its
280,664-byte Aizome manifest has SHA-256
`0adfb8969ab6eaaed592bdec5150efd910ee2ff4f403f2bc36e3974e7453f8a9`.
The SHM workload measurements do not isolate any one of these changes.

The [direct bridge to Rejected attachments](sources/lifecycle-to-rejected.patch.gz)
restores the complete historical chain, including the original Main snapshot
`ede121c1`. The [direct updated-Main bridge](sources/lifecycle-to-main-e756.patch.gz)
restores `e756c762` separately. Its only change from the historical Main snapshot
is root `flake.lock`; their Aizome trees are byte-identical. This is not a claim
of full declared-domain equality: both inventories remain separate.

The [complete replay](sources/lifecycle-reconstruction.log) verifies all eleven
distinct payload inventories and every recorded Aizome manifest in a disposable
Git repository without historical commit objects or a new commit. The helper
derives the verified count from the payloads it actually checks. No compiler,
compositor or benchmark runs during replay, and no unmeasured intermediate
source anchor is added.

The [fresh validation receipt](lifecycle-traversal-validation.txt) records
default/optimized-Python replays, owned poisoned-Git-environment controls and
failing hash/tree/source/raw-symlink/driver-count controls under `python -O`.
The [baseline binding](lifecycle-traversal-baseline-binding.txt) distinguishes
logical Main source `e756c762` from the reused ELFs' original `ede121c1` build
source and records the independently checked compiler/profile/native-library
equivalence. The original Main and every older measured stage remain intact.

After a squash merge, compare the published tree's declared inventory with
Lifecycle and traversal before replaying. Source equivalence uses contents,
executable modes and symlink blobs, not commit ancestry. Public-page source
identity and figures are checked separately from this runtime-source domain.


## Native-wakeups reconstruction anchor

This source restores timed output eligibility for cursor, drag, lock and
not-yet-mapped surfaces and strengthens native buffer lifecycle guards. Its
frozen production source is the full PR-linked 006ae revision above. The
280,934-byte Aizome manifest has SHA-256
`7ecfd368dc7211acb1f94cb8478c5aa9f735f67c940dd84444f4aa0d36aa0c94`.
The ordinary SHM workloads do not exercise presentation timestamps or the native
GPU-buffer path and do not isolate these correctness changes.

The [direct bridge to Lifecycle and traversal](sources/native-to-lifecycle.patch.gz)
restores the existing chain and its separate original-Main and updated-Main
payloads. The [complete replay](sources/native-reconstruction.log) verifies
all twelve distinct measured/baseline inventories and every recorded Aizome
manifest in a disposable repository without historical commit objects or a
new commit. The count is derived from the payload catalog actually verified.
The updated-Main bridge starts from the restored Lifecycle payload, preserving
its own complete inventory separately from original Main's ELF build source.

The [fresh validation receipt](native-wakeups-validation.txt) records default
and optimized-Python replays, owned poisoned-Git-environment controls and
failing hash/tree/source/raw-symlink/driver-count controls under `python -O`.
The [baseline binding](native-wakeups-baseline-binding.txt) retains the actual
original ELF source IDs and the current source/profile/environment proof.
Historical f533 mapping captures and tree microbenchmarks remain separately
identified observations; they were not rerun for 006ae.

The selected Native wakeups production/driver ELFs were originally compiled
from f8c5eda577df2a863d7511b07788adcdfd5ed1df during unmeasured setup. The only
source change to 006ae is a service-fixture inclusion in
`desktop/aizome/nix/shm-tests.nix`. Both production and separate-driver Cargo
commands were rerun from the complete exact 006ae archive in the same private
source/target paths and retained identical ELFs on cache hits. Identity rows
keep f8c5 as their compile origin and bind the separate 006ae source archive,
manifest and inventory; no observations were collected at f8c5.

After a squash merge, compare the published tree's declared inventory with
Native wakeups before replaying. Equal bytes, executable modes and symlink
blobs establish this runtime-source equivalence independently of commit
ancestry. Evidence and public-page source are outside that identity domain.


## Final packaging recipe (unmeasured replay entry)

After the Native wakeups timing source was frozen,
[`a4d310ab5fbfc403d93e8ad1c05d5d99381e51ac`](https://github.com/bitemyapp/sekka/pull/604/commits/a4d310ab5fbfc403d93e8ad1c05d5d99381e51ac)
changed only the Nix gate's generated-unit dependency closure in
`desktop/aizome/nix/shm-tests.nix`. It is an unmeasured packaging recipe, not a
additional measured/baseline payload. The Native measurements still identify
006ae and f8c5 ELF compile origins exactly as recorded above.

The [final-recipe inventory](sources/native-wakeups-final-recipe-tree.txt.gz)
has decompressed SHA-256
`232a5b3ad9ba45c062aebb4c6f81b5faf6958aa41a285a4d30aec94016078fa0`.
The [direct recipe-to-measured bridge](sources/final-recipe-to-native.patch.gz)
restores the exact 006ae Native inventory before replaying the twelve-payload
chain. The helper recognizes this entry inventory, applies the bridge and then
verifies Native normally; the recipe entry is excluded from its measured count.
Final documentation/page commits whose declared inventory equals this recipe
can use the same entry after a squash merge. Compare inventory bytes first.

The [recipe-entry replay](sources/native-final-recipe-reconstruction.log) and
[fresh validation receipt](native-wakeups-validation.txt) retain the complete
replay and controls. No production build or timing at a4d310ab is implied.
To reproduce the exact measured stage, restore 006ae before building. A fresh
comparison at the later `HEAD` uses that later source and must retain its own
source identity and observations.


## Lifetime-cleanup reconstruction anchor

This stage cleans up server-destroyed explicit-sync add-ons without clearing
replacement state, and restores initial paced-commit wakeups for special roots and their applied
children without primary scanout metadata. Its frozen measured source and original
production/driver ELF compile source are both
`ed9d779be6df4165330cbcd6676218fb698a1b42`. The 280,934-byte Aizome manifest
has SHA-256 `8c1da447183b28c038dccb18195d158b520077f7c355433e96c1b6212dc83315`.
These ordinary SHM workloads do not exercise explicit-sync add-on destruction
or presentation timestamps, and do not isolate the correctness changes.

The [direct bridge to Native wakeups](sources/lifetime-to-native.patch.gz)
restores its exact 006ae measured payload before replaying the existing chain.
The [complete replay](sources/lifetime-cleanup-reconstruction.log) verifies all
thirteen distinct measured/baseline inventories and every recorded Aizome
manifest in a disposable repository without historical commit objects or a
new commit. The count derives from the actual verified catalog. The earlier
a4 unmeasured recipe entry remains available for its own twelve-payload chain;
it is not added to the measured catalog.

The [fresh validation receipt](lifetime-cleanup-validation.txt) records default
and optimized-Python replays, owned poisoned-Git-environment controls and
failing hash/tree/source/raw-symlink/driver-count controls under `python -O`.
The [baseline binding](lifetime-cleanup-baseline-binding.txt) keeps original
Main ELF source ede separate from logical Main e756 and records current
source/profile/environment/ELF identities. Native wakeups and every earlier
measurement remain unchanged. Historical mapping captures identify only their
own samples, not the new run's uncaptured mappings.

After a squash merge, compare the published tree's declared inventory with
Lifetime cleanup before replaying. Equal bytes, executable modes and symlink
blobs establish this runtime-source equivalence independently of commit
ancestry. Evidence and public-page source remain outside that identity domain.


## Image-lifetimes reconstruction anchor

This stage drops a Pixman image before its backing owner, preserving backing
memory through image destruction. The measured source and actual current
production/driver ELF compile source are both
`3a52060ad518a055d60ce757430f9c48a2519004`. The 281,072-byte Aizome manifest
has SHA-256 `8ad022c44f5d7666dbfae6e91aae403e075091d2c450e45c81ca16707f7eb0e2`.
These whole-workload observations do not isolate image destruction or certify
callback/backing lifetimes. Component correctness checks remain separate.

The [direct bridge to Lifetime cleanup](sources/image-to-lifetime.patch.gz)
restores its exact ed9 measured payload before replaying the preserved chain.
The [complete replay](sources/image-lifetimes-reconstruction.log) verifies all
fourteen measured/baseline inventories and every recorded Aizome manifest
without historical commit objects or a new commit. The count derives from
the actual verified catalog. Older source-entry replays retain their original
counts: ed9 restores thirteen; the unmeasured a4 recipe entry restores twelve
and remains outside the measured catalog.

The [validation receipt](image-lifetimes-validation.txt) records default/-O
positive replays, owned poisoned-Git controls and failing hash/tree/source/
raw-symlink/driver-count controls under `python -O`. The
[baseline binding](image-lifetimes-baseline-binding.txt) preserves actual ede
Main ELF/client origin separately from logical e756 Main and the new 3a520
current compile origin. Current profiles, compiler/tool exports, selected
libraries and closure identities are recorded independently of source contents.

No new mapping or tree timing was collected for this source. Historical ed9
and f533 observations retain their own source, artifacts and limits, and do
not identify this run's uncaptured mappings or cause. All previous raw records
remain intact. After a squash merge, compare the declared inventory with Image
lifetimes before replaying: equal bytes, executable modes and symlink blobs
establish runtime-source equivalence independently of ancestry. Evidence and
public-page source remain outside that identity domain.
