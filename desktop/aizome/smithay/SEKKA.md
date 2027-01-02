# Smithay in Sekka

Aizome builds this fork as a path dependency. Smithay owns the lifetime
of each shared-memory buffer from commit through its last reader. The
state machine uses [aizome-typestate](../crates/aizome-typestate), based on the import
from [Sekka #290](https://github.com/bitemyapp/sekka/pull/290) at
`57db921e`. See [#600](https://github.com/bitemyapp/sekka/pull/600)
for the earlier compositor-side work.

## Upstream base

The base is the [Smithay 0.7.0 crate](https://crates.io/crates/smithay/0.7.0)
that Aizome's lockfile pinned. The archive has SHA-256
`740cea6927892bc182d5bf70c8f79806c8bc9f68f2fb96e55a30be171b63af98`.
Its Cargo provenance records upstream commit
[`a166cf4c94b5aedc332a65aa1dd753e8148829c3`](https://github.com/Smithay/smithay/commit/a166cf4c94b5aedc332a65aa1dd753e8148829c3).
The [MIT license](LICENSE.txt) ships with Aizome.

The import retained the library, build script, GBM probes, examples,
benches, normalized manifest, license, README, changelog and formatting
and lint settings. To review the local patches, compare this directory
with the unpacked crate, ignoring trailing whitespace. The fork keeps
the upstream package name and version, disables publication and requires
Rust 1.90 for `aizome-typestate`.

## Reviewing the local changes

The first import commit contains the published crate. Start a review
after the subsequent whitespace-only normalization and typestate import.
The local behavior changes are concentrated in these areas.

- [SHM usage](src/wayland/shm/usage.rs) keeps one machine on each
  Wayland resource. Only the reading state carries a count, which is
  nonzero. The last guard sends the release while the same mutex
  excludes a new commit or destruction. No event is sent after destroy.
- [Compositor transactions](src/wayland/compositor/transaction.rs)
  take the committed updates of direct children by value. The
  [surface tree](src/wayland/compositor/tree.rs) records each dependency
  by surface and commit serial. A delayed update stays separately
  addressable until application. After reparenting, two roots may need
  different prefixes of the same child's commits. Each can apply as
  soon as its own constraints allow. A child that moved out of the
  submitting applied tree needs its own rendering callback. Coverage is
  classified after all states apply, using applied membership rather than
  live parent associations. Detached callbacks cover their own applied
  descendants without duplicate notifications or repeated subtree walks.
- [Renderer surface state](src/backend/renderer/utils/wayland.rs)
  distinguishes unmapped, retained and copied content. The single
  drawing context gets a scoped upload request. Only a successful
  independent copy, including a retry in that context, can replace
  client storage. A [Pixman image](src/backend/renderer/pixman/mod.rs)
  keeps a read alive across clones.
- Subsurface content and visible membership have separate snapshots.
  A desynchronized child can apply its content while its addition,
  position and stacking wait for the parent's applied commit. Order is
  copied only when membership or stacking changes. Snapshots use weak
  role handles that resolve their generation and current data in one backend
  lookup, so destroying a role takes effect immediately and a
  delayed parent cannot restore an old association. The child retains its
  role identity when its parent dies. The interface must be destroyed
  before another subsurface interface can be created.
- Committed DMA-BUF attachments also retain release ownership through
  cached updates and renderer references. Counts are local to the
  allocation and distinguish exported Wayland resources. The common
  single-resource case uses inline storage. Explicit release points
  wait for the last read of that resource, including a cached commit
  discarded while an earlier renderer still reads the same buffer.
  Points on the same timeline coalesce to their maximum, keeping
  deferred storage bounded by distinct timelines rather than commits.
  Retained reader counts use `aizome-typestate` as well: reading and
  silenced states both carry nonzero counts. A destruction callback cannot
  rearm legacy release, while its final reader still completes the points.
  The stored machine fits the previous count and permission fields.
  Only a commit arms a release point. Pending points can be discarded,
  and surface cleanup survives destruction and recreation of the
  explicit-sync protocol object.
- Request generations keep the API used by the pending state-machine
  work in #290, including long-lived owners and detached workers. Each
  issued request gets a nonzero, process-unique number. Issuers and tickets
  remain one word; checking and retirement are local, while issuing uses
  a checked relaxed atomic increment that may retry under contention. This
  fixes cross-issuer confusion without adding work to Smithay's buffer path,
  which uses `machine!`.

## Porting from upstream

- `BufferAssignment::NewBuffer` carries a non-cloneable attachment.
  An attach that was never committed does not earn a release. Multiple
  simultaneous reads of one SHM buffer earn a single release at the end.
- Foreign buffer owners that enter Rust from native resource destruction
  callbacks must wrap their teardown in `with_buffer_release_silenced` before
  dropping or recommitting attachments. This public safe helper keeps a
  silenced busy interval across reentrant teardown. EGL does not dispatch
  `BufferHandler::buffer_destroyed`; the system backend's foreign liveness
  listener may run after an earlier native listener. Native owner destructors
  run after that listener and already see the resource dead. This contract
  does not promise automatic liveness detection inside arbitrary earlier
  foreign listeners.
- Explicit synchronization requires a DMA-BUF attachment and both acquire
  and release points on each commit that attaches a buffer. Invalid requests
  receive the protocol error before their pending state can be applied.
- `on_commit_buffer_handler_with_shm` offers a scoped `ShmUpload`.
  The sealed `CopyShm` trait permits an independent GLES copy.
  `GlesError::ShmUploadError` leaves the buffer retained for retry.
  Use `is_mapped()` to test for content. After a copy, `buffer()` is empty.
  Copied SHM elements also report no Wayland underlying storage, so consumers
  cannot use the released client buffer for a cursor plane or direct scanout.
  If the only drawing context is lost, new content needs a new commit.
- `commit_synchronized` identifies callbacks covered by the root.
  Effective desynchronization submits previously synchronized commits.
  A subsurface whose parent has died is effectively desynchronized even
  if its own sync flag remains set. It stays unmapped while its old role
  exists, but locally queued content can apply and release client storage.
  The conservative GLES commit helper may copy that content while hidden.
  Destroying a subsurface role removes the association and submits
  locally queued content that has become independent. Dependencies
  already reachable from an independent update retain their constraints.
  A child's addition, stacking and position change on the parent's
  applied commit. Parent position snapshots merge as ordinary cached
  values before updating the child.
- Blockers express readiness (`Pending` or `Released`). The fork drops
  `BlockerState::Cancelled`. Discarding the dependencies of a cancelled
  parent could strand an independent child or bypass a shared fence.
  None of the built-in blockers or Aizome's timers requires cancellation.
  A surface that commits blockers arranges a client-queue wake on destruction,
  including server-initiated teardown. Live dependencies retain their own
  constraints. Surfaces that never commit blockers need no wake hook.

## Integrating changes

The location and packaging follow Aidan Coyne's
[XWayland work in #485](https://github.com/bitemyapp/sekka/pull/485).
That work uses a different Smithay base. Keep one fork when combining
the two, and preserve the release tests for both renderers.

The typestate import retains the owned request API from #290 and includes
the cross-issuer and exhaustion fixes described above. When combining later
state-machine work, preserve those contracts and run its unit and documentation
tests, including the checked compile-fail examples.

Build through Aizome's workspace and lockfile. Add library build inputs to
the [shared input manifest](../scripts/smithay-inputs.txt). The Nix source
filter, core ABI fingerprint and checkout watcher all consume it, so a
logic library built from a different fork cannot load into the session.

## Testing the fork

`nix build .#checks.x86_64-linux.aizome-shm` runs the component gate
without a render node: every Pixman protocol case (including `ownership::`),
the core's scheduling and FIFO units, the checkout watcher and the fork's
library unit tests under Aizome's feature set. Native buffer destruction
controls also run with the system Wayland backend. The gate selects Mesa's
software EGL driver and requires the three
guarded GLES SHM import regressions: partial-damage texture reuse, a fault
while creating a texture and a fault while reusing one. These cases fail
rather than skip if EGL/GLES is unavailable. Kernel syncobj cases may skip
in the sandbox, and GBM-backed early-import and compositor GLES integration
still require the local device gates below.

Run the [Aizome protocol tests](../../../DEVELOPERS.md) against both
renderers. A machine without a render node can still run all Pixman
cases directly from the repository root.

```sh
nix develop .#aizome -c cargo test --locked --manifest-path desktop/aizome/Cargo.toml \
  -p aizome-comp --test protocols -- --skip _gles
```

For the library tests, including the SHM state transitions, use a
standalone copy. This keeps the upstream development dependencies
outside the compositor's lockfile. Start in the repository root in
`nix develop .#aizome`. The first invocation needs registry access for
any missing development dependencies. Subsequent runs in that copy can
use `--locked`. On a machine with syncobj timeline support, require the
kernel cases to execute with `SMITHAY_TEST_REQUIRE_SYNCOBJ=1`; an absent
or unsuitable device then fails the suite instead of skipping them.
Also set `SMITHAY_TEST_REQUIRE_GLES=1` to require the real GLES SHM fault
and texture-reuse regressions. They otherwise report an explicit skip
when no EGL device is available.

```sh
scratch=$(mktemp -d)
git archive HEAD desktop/aizome/smithay desktop/aizome/wayland-backend desktop/aizome/crates/aizome-typestate |
  tar -x -C "$scratch"
fork="$scratch/desktop/aizome/smithay"
cp desktop/aizome/Cargo.lock "$fork/Cargo.lock"
SMITHAY_TEST_REQUIRE_SYNCOBJ=1 SMITHAY_TEST_REQUIRE_GLES=1 cargo test --manifest-path "$fork/Cargo.toml" --lib --no-default-features \
  --features backend_drm,backend_gbm,backend_egl,backend_libinput,backend_udev,backend_session_libseat,backend_winit,desktop,renderer_gl,renderer_pixman,renderer_multi,wayland_frontend
```
