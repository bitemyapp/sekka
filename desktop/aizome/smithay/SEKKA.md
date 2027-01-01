# Smithay in Sekka

Aizome builds this fork as a path dependency. Smithay owns the lifetime
of each shared-memory buffer from commit through its last reader. The
state machine uses [aizome-typestate](../crates/aizome-typestate), imported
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

## Integrating changes

The location and packaging follow Aidan Coyne's
[XWayland work in #485](https://github.com/bitemyapp/sekka/pull/485).
That work uses a different Smithay base. Keep one fork when combining
the two, and preserve the release tests for both renderers.

Build through Aizome's workspace and lockfile. Keep Smithay's build
inputs in [the Nix source filter](../nix/default.nix) and in the
[core's ABI fingerprint](../crates/aizome-comp-core/build.rs) so a
logic library built from a different fork cannot load into the session.
