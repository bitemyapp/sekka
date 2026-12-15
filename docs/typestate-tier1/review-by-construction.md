# PR 290 review · Which failures can Rust rule out?

[PR 290](https://github.com/bitemyapp/sekka/pull/290) at
[ea7118fd](https://github.com/bitemyapp/sekka/tree/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d)
on 15 December 2026. The numbers below follow the 22 findings in the
follow-up review. Source links point to the code reviewed. The proposed
APIs and tests are suggestions for follow-up commits.

## Merge recommendation

**Request changes.** Start with Hako. A successful Undo into an existing
folder can cause Redo to move unrelated files in that folder to Trash.
Checking only failed or incomplete restores would leave this case open.

| Priority | Findings | Reason |
| --- | --- | --- |
| Fix before merge | [2](#hako), [3 and 16](#kakehashi), [12](#tansu-and-aizome-sys) | Reproduced incorrect history, lost drive identity, a missing partial-write warning and a reversal of resize direction. |
| Close API gaps in this PR | [1](#genkan), [17](#kakehashi) | The public interfaces permit combinations the shipped callers avoid. |
| Decide the policy and cover it with tests | [18](#kakehashi), [14](#tansu-and-aizome-sys) | How much of the reviewed identity must still be observable before proceeding? |
| Fix separately or alongside related work | [13](#tansu-and-aizome-sys), [10–11](#genkan), [20](#yukimi), [21–22](#hako) | Stale plans, fixture and lint reliability, error handling and narrower history inputs. |
| Qualify the claim before expanding scope | [4–9](#genkan), [15](#tansu-and-aizome-sys), [19](#yukimi) | Interrupted UI states, extra validation already in place, or behavior dependent on the platform and timing. |

## Which guarantees are cheap?

The cheapest improvement is often **removing an argument**. If a prepared
session owns its plan, confirmation has no slot for a different plan. If
the partition step returns the only value that can fit its filesystem,
there is no second operation to pair it with. Equal lifetimes alone don't
prove two values came from the same operation.

Use [ordinary Rust modules and consuming methods](../state-machine-crates.md#design-rules-for-the-reification).
Keep constructors and fields private, close alternate entry points and
avoid `Clone`, `Default` or deserialization on proofs that would permit
reuse or fabrication. Safe callers can still drop a value. Recovery after
a crash still needs durable state. A private constructor can force a check
to run, but the implementation must still check the right thing.

| What Rust can enforce | Examples | Expected runtime cost |
| --- | --- | --- |
| An invalid call cannot be expressed through the public API | Mix two installation plans (1), query an arbitrary handle (17), start deletion before recording it (20) | Move existing data into private types. No extra allocation, I/O or dynamic dispatch required. |
| Callers cannot skip a required check | Resolve a resize (12), reinstate a plan (13), validate a Trash name (21) | Compare the existing snapshot, walk a plan or scan a name. |
| An uncertain result cannot be passed where proof is required | Partial restore (2), incomplete log (16), lost port (18) | Retain evidence, sometimes as much as one path per placement. A conservative decision can prompt a warning or another review. |

Effort estimates below are rough person-days including focused regression
tests, excluding platform qualification. See [verification](#verification-and-costs)
for the limits of the measurements.

## Hako

### 2 · Give Redo only the entries that Undo restored

[Restore][restore] adds the destination folder to `Report.done` after a
merge. [Undo][undo] turns the reported destination into `Record::Made`.
In a temporary Trash, the destination already contained a newer file.
The parent was merged in every case below.

| What happened to the original children | Redo offered | What Redo did to the newer file |
| --- | --- | --- |
| All restored | Yes | Moved it to Trash |
| One restored, one skipped | Yes | Moved it to Trash |
| All skipped | Yes | Moved it to Trash |
| Permission denied on two successive attempts | Yes, twice | Moved it to Trash |

The file was recoverable. The [whole-folder inverse][old-undo] predates
this PR. The [retry accounting][retry] is new. Both failures counted as
progress, so the step survived its second failure. Even when the source
folder disappears, the destination can still contain unrelated files.

**Proposed invariant.** Only the placement worker can issue a receipt for
a destination. Keep `Report` for display. Hide the history constructors
that take raw paths, including the ones [used by the UI][jobs]. Build on
[`MoveParts`][parts] and the [transfer worker's existing bookkeeping][moves].

- A rename into a fresh destination earns one receipt for the subtree.
  Merging into an existing directory earns none for that directory. Record
  each subtree actually placed, under its final name after Keep Both.
- Preserve placements across a later error or cancellation. Keep what
  remains in Trash separately. A copy whose source survives a failed sync
  counts as a placement only. A move also needs evidence of source removal.
- Have `Progress` own a first receipt and the rest, so a Redo entry
  cannot be empty. With no placements, distinguish a deliberate decline
  from hard failure. Only the latter should spend a retry. A warning
  about items still in Trash by itself cannot distinguish the two.

**Check.** Make constructing history from `report.done` fail to compile.
Exercise all four rows, cancellation after one child, Keep Both and a
cross-filesystem sync failure. A later replacement at a recorded path
still needs an identity check if Redo must detect it.

**Cost · 3–5 days** including the forward Move path in finding 22. A
rename still needs one record. A merge retains O(k) paths for k independent
placements. At 100,000 paths averaging 100 bytes plus an illustrative
24-byte header each, that's about 12 MB before spare capacity, allocator
overhead and copies. Share large immutable lists if history clones them.
Avoid repeated linear searches and removals from a pending list.

### 21–22 · Keep names and outcomes narrow

**21.** [`Entry`][gone] permits names outside its stated invariant. The
[normal listing][listing] starts with directory entries. No malformed
entry from the UI was demonstrated. Validate exactly one normal filename
on construction, including after removing `.trashinfo`. A private
`TrashName(OsString)` can reject empty names, separators, dot entries and
NUL once and carry that invariant through `Gone`. **¼–½ day**, one scan
with no extra allocation when taking ownership.

**22.** Rechecking an item already proven gone would need exact inode
and change-time reuse to confuse the receipt. [The next restore][original] checks the
original path too. For a different original path the supported consequence
is a spurious retry. Return `Gone` or a remaining receipt from restore and
consume that result when filing history. The more concrete issue is
[forward Move][jobs] recording a whole-folder move when sources remain.
Use the receipts from finding 2 for both Move and Put Back.

## Kakehashi

### 3 and 18 · Preserve the strongest drive identity already seen

**3.** On Linux, the [macOS registry walker][mac] read a synthetic plist
modeled on a [published registry tree][tree]. Adding an intermediate
storage driver node with `idVendor` lost the serial and location. Vendor
and product survived this fixture. Removing the node restored both missing
fields. The serial issue predates the PR. The new port field inherits it.

Only a USB device boundary should start a new identity. Carry its data
through interface and driver nodes. Test a hub with a serial above a
serial-less device too. Blindly filling empty fields from ancestors would
give the child its hub's identity.

**18.** With otherwise identical serial-less drives, [selection][select]
followed port A → missing → B. An [open review][review-drive] of A
rejected B directly but accepted a missing port. Confirmation can then
store the weaker reading. The [missing-port fallback][port-test] is
deliberate. Treat stricter behavior as a policy change.

**Proposal.** Give `DriveIdentity` exact equality on the [six stable
fields][same] and port evidence. Keep this reviewed value separate from
refreshable drive details. Have a single comparison return a checked
target or an explicit mismatch or insufficient-evidence result. Once A is
known, retain A during a missing poll and require a fresh match or
reselection before writing. Apply the same rule in the helper. Distinguish
unsupported ports (currently Windows) from a failed observation. Old
plans lacking a port need a compatibility rule. Distinguishing them from
new plans with unknown ports may require a format version.

**Cost · 1–2 days** for the walker, comparison and tests, plus any format
migration. No extra enumeration on the normal path. Transient loss can
prompt a retry. Identical media in one port can still look alike.

### 16 · Preserve completed progress records

Two complete reports (preparing, then writing) followed by an incomplete
UTF-8 character in a third produced `touched = false` at exit when no
earlier poll had accepted a report. [The reader][reader] decodes the
entire unread suffix together. An unfinished line of valid UTF-8 alone
did not cause this. The [failure view][failure] always says “Not written”.
What changes is whether it warns about a partial write.

Read bytes, split at newlines and decode each complete record separately.
Carry both the reports and `Clean` or `Indeterminate` read status into
`Exit`. Preserve earlier write evidence across polls. Restrict `Untouched`
to positive evidence, such as a helper that never started or a verified
empty log under the helper's first-report contract. Require that proof
for the no-write message. An unreadable log with no conclusive report
should warn that writing may have begun.

**Cost · ½–1 day.** No extra polls. Retain the unfinished record between
reads. Some failures will get a conservative warning. Test each split of
a multibyte character, with and without a prior poll, and distinguish
empty, unreadable and truncated logs.

### 17 · Accept only synchronous Windows handles

[The new safe queries][win] take any `AsHandle`. [Microsoft's contract][ms]
requires an `OVERLAPPED` structure for asynchronous handles. The [writer][writer]
opens synchronous handles. This is an API gap with no observed native
failure. Put fixed synchronous opens behind a private-field `SyncDisk`
and require it for every safe synchronous query. Keep arbitrary flags and
unchecked conversions out of its public constructors. A plain `File`
should fail the query's compile-time test.

The [extent array][extents] and [storage descriptor][descriptor] casts
predate this PR. Parse both from slices bounded by the returned byte
count. Check lengths, offsets and valid field representations before
producing Rust values. Test short and inconsistent replies.
**1–2 days** for both changes, including caller
updates. The wrapper needs no extra system calls. Parsing adds bounds
checks and can reuse existing buffers. Verify on Windows CI.

## Tansu and aizome-sys

### 12 · Queue the resize the person saw

In the mock backend, Resize opened at 140 GiB. After the partition and
filesystem grew to 200 GiB, selecting 160 GiB gave a **Grow** button.
The queue and Apply said **Shrink**. Apply still required confirmation.
[Sheet lookup][locate]
allows a size change. [Queueing][resize] calculates direction again from
the fresh size.

Use a private `ResizeIntent` with the reviewed identity, initial segment
size and chosen size. Derive both the label and operation from it.
Resolve it against the current snapshot, checking block identity and
partition geometry independently. Only `ValidatedResize` can enter the
queue. If either starting size changed, reopen the sheet. Test both sizes
changing together and each changing alone.

Keep the later filesystem fit tolerant of alignment by UDisks. Let the
completed partition step carry its own target into a consuming `fit(self)`.
[`Op::fit(&Moved)`][fit] currently pairs an operation with a cloneable
receipt using a [plan-local number][op-id]. The normal run keeps the
receipt on its own item. Removing the second input prevents pairing the
receipt with another plan. Making `Moved` non-cloneable and consuming it
prevents spending it twice. Apply the same idea to `Made` and flags.

**Cost · ½–1 day** for the sheet and queue. No extra bus round trip.
Consuming receipts also requires restructuring how the run stores and
takes completed steps. That can follow separately.

### 13 · Reconcile plans whenever they return to the editor

After an aligned grow and a simulated failure fitting the filesystem,
Done left one invalid operation. In a separate test a mock stick swap
pruned two operations, then Undo restored a stale Format. Apply refused
both plans. [Refresh][refresh] consumed the generation while pruning was
suspended for a run. [Done][done] and [Undo][unplan] could then leave
the plan stale until the next generation change.

Keep the editable plan and history private. Have history and run dismissal
return candidate plans. Make a single method reconcile a candidate against
the current snapshot before installing it, even at the same generation.
Use it for Done, Close, Undo and ordinary refresh. Drop stale confirmations
and dependent operations together. Keep the active run intact. Never
retarget an operation to make it pass.

**Cost · 1–2 days.** An extra pass over the plan on dismissal and Undo,
using the existing snapshot. Test both sequences and a stopped run.
Keep the final Apply and backend checks for later changes.

### 14 · Decide what a destructive review covers

A table sheet still queued New Partition Table after a child's filesystem
ID and type changed. Separately, a direct Format check accepted a blank,
same-sized mapping backed by a different partition on the same drive.
Changing the filesystem ID was rejected in the control. [Identity][identity]
finds the drive through the backing chain but omits the backing partition.
A table records child paths and partition UUIDs.

For operations that replace contents, capture a bounded backing chain.
For table replacement, include sorted child geometry and filesystem
identifiers. Extend the existing `Change::HOLDS` policy so the operation
still determines the comparison. Preserve planned changes such as creating
a partition after replacing its table. Test those as well as both refusals.

**Cost · 2–4 days.** More snapshot data, comparisons and potential
re-reviews while devices settle. Table comparison already sorts children.
The stronger rule belongs only where the reviewed contents matter.

### 15 · Check alignment before changing the range rule

[`made_flags`][flags] can reject a start shifted outside the requested
interval. [libblockdev 3.5][libblock] rounds creation size down. Whether
a 1 MiB request on a 4 MiB grain reaches the flags step is unresolved.
BIOS boot type alone [skips that step][bits] when flag bits are zero.
Try a case requiring flags in a disposable VM and record the actual
extent before relaxing the check. A creation receipt can bind the next
step to the observed partition. The allowed alignment still needs a
runtime rule and platform evidence.

## Genkan

### 1 · Make preparation own the plan it authorizes

[`Preparing`][preparing] accepts an input stream and returns the request
separately. It later borrows any `Prepared`. [`Awaiting::confirm`][awaiting]
takes a separately supplied plan. The phrase still has to match that
plan. [`Authorized::of`][authorized] accepts the confirmation alone.
The [shipped helper][helper] uses one plan throughout and [`execute`][execute]
checks generated configuration, disk and firmware before writing. No
wrong-disk install through the GUI was demonstrated.

Put the reader behind the helper entry point and keep injected readers
internal for tests. Parse the request into the plan owned by `Preparing`.
The proposed signatures show which arguments disappear.

```text
Preparing::prepare(self) -> Result<Option<Awaiting>>
Awaiting::confirm(self)  -> Result<Option<ExecutableInstall>>
ExecutableInstall::execute(self) -> Result<()>
```

`Awaiting` owns the receiver, plan and preparation. Only a matching
confirmation produces the private-field bundle consumed by `execute`.
Move lower-level write authorization inside that path. Route one-shot
install through the same internal bundle and keep preflight read-only.
Keep live disk, configuration and firmware checks. Stdin alone cannot
bind a plan to its preparation. A nonce could bind a reply to a particular
preparation across processes, at the cost of a protocol change. Neither
approach proves when someone decided to confirm.

**Cost · 1–2 days** for the Rust API, helper and tests. No new I/O or
allocation required. Callers of the split API must migrate. Require
compile failures for substituting another plan, supplying an unrelated
preparation and acquiring write authority from a bare confirmation.
Retest withdrawal, preparation failure and both helper routes.

### 4–8 · Define what an interrupted window may show

The [current UI][panic] does not continue after a transition panic.
Findings 4–6 matter if a future caller recovers. Keep these separate from
ordinary error handling.

| Finding | Assessment and proposed constraint |
| --- | --- |
| 4 · Disk status | [Interrupted flow][written] reports zero steps. With an existing failure this can imply the disk is unchanged. Give interruption an explicit unknown disk status. |
| 5 · Swap | [Ordinary memory failure][memory] clears swap. Unwinding earlier can leave a [checked, disabled toggle][toggle]. Derive effective swap from usable memory state. |
| 6 · Navigation | [Back][back] and cache warming can remain enabled. Confirmation stays blocked. Derive all allowed actions from an exhaustive view of the flow, with an inert interrupted case. |
| 7 · Stale answers | [Failed review][ticket] leaves the ticket current. Retire it on every terminal answer. Route display changes through the accepted transition and keep legitimate timing logs separate. No duplicate producer was established. |
| 8 · Wildcards | The main dispatchers enumerate states. The lint covers `installing()` but misses [other queries][wildcards]. Derive the controls in one exhaustive match without wildcard arms. Adding a state then forces a decision about its controls. |

These changes can replace existing flags and branches. The main cost is
touching multiple UI handlers and testing the fallback with interrupted
machines and late events.

### 9–11 · Tighten the boundary that actually has the evidence

- **9 · Disk path.** The first check is lexical. Later checks require the
  [listed path][path] and [canonical block-device identity][canonical].
  The claimed information disclosure was unconfirmed. Validate the opened
  descriptor's device kind and identity before constructing the locked
  value. Reuse the metadata read and test supported device aliases.
- **10 · Fixture output.** [The fixture][pipes] waits for exit before
  draining pipes. A child filling either can time out. Own both drains,
  timeout and reap in one runner. Test output larger than pipe capacity
  on both streams. Extra reader tasks or temporary storage affect fixtures.
- **11 · Program lint.** A standalone Clippy example rejected a denied
  method by default. Allowing the style or all group suppressed the
  diagnostic on the tested toolchain. Restriction and warnings did not.
  [Genkan's gate][lint] counts three exceptions in one file. Pin the
  allowed sites and add a negative CI fixture for broad allowances in
  Genkan and Yukimi. This adds CI maintenance and no application work at
  runtime. It remains a lint policy for the libraries.

## Yukimi

### 20 · Separate recording failure from partial deletion

[Failure to record][record] prevents deletion but still runs saved
configuration pruning and attempts a menu rewrite. If that fails too,
[the second error][menu] hides the first. The error still prevents garbage
collection on this path.

Make successful durable recording the only constructor of `RecordedDeletion`.
Have that value own the exact deletion request. Only it can arm the existing
`Unsettled` guard and start deletion. A `DeletionAttempted` must lead through
menu repair even if the command failed partway. Preserve both errors in the
result. Keep the independent no-deletion path and its existing policy for
collecting garbage.

**Cost · ½–1 day.** No extra successful-path I/O. Cover both deletion
entry points. Inject a recording failure and verify no pruning or rewrite,
then inject a partial deletion and failed repair and verify both errors
survive and collection is blocked.

### 19 · Distinguish a worker result from completed recovery

[The client][client] can return while recovery still competes for the
lock. Three menu attempts require a pre-existing marker and repeated
failures because [startup recovery][startup] logs and continues. This is
conditional contention. Keep `WorkerResult` distinct from a settled
operation. Require evidence that recovery finished before promising the
next operation can proceed. A result file alone cannot justify skipping
recovery. Waiting for the unit or an explicit acknowledgement adds latency
and needs timeout, failure and crash tests across processes.

## Smaller follow-ups

- **Hako.** [`Move::commit`][commit-move] checks the parent directory.
  Let the move rename its own partial copy, so no other placement in
  that directory can be passed in. Bound Redo when partial results add
  multiple entries. The [current forget path][forget] checks the named can.
- **Tansu.** Clear typed Apply answers when their operations disappear.
  Cover dependent creates after a dropped table change. A settle delay
  requires a discrepancy over 1 MiB with no size change. [Stock systemd
  rules][udev] also emit the unversioned USB alias. Versioned links alone
  do not establish lost port identity.
- **Genkan.** Cancellation reporting and the separate atomic commit
  decision need distinct tests. [Staying Ready after a failed send][ready]
  is intentional. Process-group handling uses a spawned child's ID.
  Prefer checked process identifiers at system call boundaries.
- **Yukimi.** An [empty saved boot ID][boot] can count as settled. Treat
  missing evidence explicitly. Publish the migration marker by atomic
  rename. Desktop environment inheritance is a plausible explanation for
  an earlier namespace test failure. Its cause is unverified. A [separate
  Nix check][namespace] now covers the ignored tests.
- **Kakehashi.** Scope drive errors to the choice that produced them and
  derive the cancel path with `OsString` to preserve non-UTF-8 names.
  Rustdoc reported both stale links after the write code moved. Bash
  preserved spaces in the inline `RUSTDOC` assignment.

## Verification and costs

**89 existing component tests passed** at the reviewed commit on a
Linux workstation. Hako and the Genkan backend used no default
features.

| Component | Scope | Passed |
| --- | --- | ---: |
| Hako | Undo | 24 |
| Kakehashi core | Choice, drive and job | 29 |
| Tansu | UI, resize and device replacement with the mock backend | 31 |
| Genkan backend | Session | 5 |

Separate temporary probes used a temporary Trash, synthetic drive lists
and progress files, a plist fixture, the in-memory disk backend and
identity snapshots. These observations are outside the 89 tests. The
probes are not committed regression tests. No native Windows or macOS
run, package or ISO build, VM installation, physical-device test or
benchmark was part of this review.

For each proposed static guarantee, add a [checked `compile_fail` test
and a passing twin][doctests]. Confirm the first diagnostic is the intended
one. In particular, a missing import or an earlier argument mismatch can
make a weak test pass. For each private constructor, test the runtime
decision that earns its result.

The branch's [earlier measurements](../typestate-tier1.md#compile-time)
put the shared crate at about 0.1 s per workspace. Hako and Tansu crate-only
builds grew by about 0.8 s and 0.5 s respectively. The [source count](../typestate-tier1.md#code-size)
grew by 22% across the files counted. Those figures cover the original
work. The incremental cost of these proposals is unmeasured. Start with
concrete types and existing storage. A new generic framework would need
its own justification.

[restore]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/desktop/aizome/apps/hako/src/fsops/transfer.rs#L273
[undo]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/desktop/aizome/apps/hako/src/fsops/undo.rs#L598
[old-undo]: https://github.com/bitemyapp/sekka/blob/3b4f2cd32854bcca3222ed819dd68a9dc094bb33/desktop/aizome/apps/hako/src/fsops/undo.rs#L158-L169
[retry]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/desktop/aizome/apps/hako/src/fsops/undo.rs#L324
[jobs]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/desktop/aizome/apps/hako/src/ui/jobs.rs#L241
[parts]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/desktop/aizome/apps/hako/src/fsops/undo.rs#L68
[moves]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/desktop/aizome/apps/hako/src/fsops/transfer.rs#L63-L92
[gone]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/desktop/aizome/apps/hako/src/fsops/trash.rs#L164
[listing]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/desktop/aizome/apps/hako/src/fsops/trash.rs#L607
[original]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/desktop/aizome/apps/hako/src/fsops/trash.rs#L111
[mac]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/apps/kakehashi/core/src/platform/macos.rs#L43
[tree]: https://stackoverflow.com/questions/54896251/iousbinterfaceopen-fails-but-i-can-get-it-to-work-by-unmounting-the-camera-w
[select]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/apps/kakehashi/core/src/choice.rs#L247
[review-drive]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/apps/kakehashi/core/src/choice.rs#L342
[port-test]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/apps/kakehashi/core/src/drive.rs#L221
[same]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/apps/kakehashi/core/src/drive.rs#L124
[reader]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/apps/kakehashi/core/src/job.rs#L231
[failure]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/apps/kakehashi/app/src/view.rs#L915
[win]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/apps/kakehashi/core/src/platform/windows.rs#L89
[ms]: https://learn.microsoft.com/en-us/windows/win32/api/ioapiset/nf-ioapiset-deviceiocontrol
[writer]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/apps/kakehashi/write/src/platform/windows.rs#L83
[extents]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/apps/kakehashi/core/src/platform/windows.rs#L234
[descriptor]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/apps/kakehashi/core/src/platform/windows.rs#L270
[locate]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/desktop/aizome/apps/tansu/src/layout.rs#L700
[resize]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/desktop/aizome/apps/tansu/src/plan.rs#L889
[fit]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/desktop/aizome/apps/tansu/src/plan.rs#L342
[op-id]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/desktop/aizome/apps/tansu/src/plan.rs#L507
[refresh]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/desktop/aizome/apps/tansu/src/app.rs#L285
[done]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/desktop/aizome/apps/tansu/src/app.rs#L788
[unplan]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/desktop/aizome/apps/tansu/src/app.rs#L1084
[identity]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/desktop/aizome/crates/aizome-sys/src/disks/confirm.rs#L299
[flags]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/desktop/aizome/apps/tansu/src/plan.rs#L394
[libblock]: https://github.com/storaged-project/libblockdev/blob/3.5.0/src/plugins/part.c#L970-L993
[bits]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/desktop/aizome/apps/tansu/src/run.rs#L314
[preparing]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/installer/genkan/rust/src/session.rs#L114-L154
[awaiting]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/installer/genkan/rust/src/session.rs#L244
[authorized]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/installer/genkan/rust/src/disk.rs#L398
[helper]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/installer/genkan/rust/src/helper.rs#L21
[execute]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/installer/genkan/rust/src/install.rs#L1029
[panic]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/docs/typestate-tier1.md#L228
[written]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/installer/genkan/ui/src/app.rs#L875
[memory]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/installer/genkan/ui/src/app.rs#L1089
[toggle]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/installer/genkan/ui/src/view/disk.rs#L117
[back]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/installer/genkan/ui/src/app.rs#L984
[ticket]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/installer/genkan/ui/src/flow.rs#L201
[wildcards]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/installer/genkan/ui/src/app.rs#L855-L872
[path]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/installer/genkan/rust/src/disk.rs#L231
[canonical]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/installer/genkan/rust/src/disk.rs#L143
[pipes]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/installer/genkan/tests/vm-fixture/src/main.rs#L21
[lint]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/installer/genkan/nix/package.nix#L84
[record]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/apps/yukimi/yukimi-helper/src/clean.rs#L72
[menu]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/apps/yukimi/yukimi-helper/src/clean.rs#L160
[client]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/apps/yukimi/yukimi-helper/src/transaction.rs#L120
[startup]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/apps/yukimi/yukimi-helper/src/main.rs#L1159
[commit-move]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/desktop/aizome/apps/hako/src/fsops/place.rs#L268
[forget]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/desktop/aizome/apps/hako/src/fsops/trash.rs#L507
[udev]: https://github.com/systemd/systemd/blob/main/rules.d/60-persistent-storage.rules.in#L102-L104
[ready]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/installer/genkan/ui/src/flow.rs#L387
[boot]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/apps/yukimi/crates/yukimi-system/src/completion.rs#L140
[namespace]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/apps/yukimi/nix/namespace-tests.nix#L23
[doctests]: https://github.com/bitemyapp/sekka/blob/ea7118fdccd4970240e0ea2d87f6a1b4dd30976d/docs/typestate-tier1.md#L36
