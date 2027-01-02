# Wayland backend in Sekka

Aizome and its Smithay fork use this narrow path fork of
[`wayland-backend` 0.3.17](https://crates.io/crates/wayland-backend/0.3.17).
The imported crates.io archive has SHA-256
`38a91b4eaddff87b1cd1074985e3713da4af2c49742d1b356b2c01670a67a078`.
Its Cargo provenance records upstream commit
[`72f7fe0d9e99cb720ed57ade0c3077aec533b6ab`](https://github.com/Smithay/wayland-rs/commit/72f7fe0d9e99cb720ed57ade0c3077aec533b6ab),
with `path_in_vcs` set to `wayland-backend`. The import came from the
locally cached published crate. The [MIT license](LICENSE.txt) ships with Aizome.

The fork retains upstream's library, build script, normalized manifest,
README, changelog and license, and keeps its name, version and Rust 1.71
minimum. Publication is disabled. The published external tests and their
manifest entries are replaced by the focused backend identity regression;
the upstream internal test sources are retained, though those require the
original wayland-rs workspace's scanner assets to run.

The production delta adds `server::WeakHandle::same_backend(&Self) -> bool`
and its Rust and system implementations. Both compare the existing
`std::sync::Weak` allocation with `Weak::ptr_eq`. No backend stays alive,
and two handles continue to compare correctly after destruction. The API
performs no allocation and adds no identity counter or object layout change.
Client-only imports are also cfg-gated so the server-only regression build
does not emit unused-import warnings.
Smithay uses it beside `ObjectId`, whose equality alone is local to one
backend; even sharing an `ObjectData` allocation cannot merge two exported
resources from separate displays.

`tests/backend_identity.rs` checks cloned and separate handles, retained
strong handles, and expired backends. The component gate runs it with the
Rust backend, then with `server_system` to check both implementations.
The standalone Smithay manifest patches its sibling fork as well; see
[the library test recipe](../smithay/SEKKA.md#testing-the-fork).
