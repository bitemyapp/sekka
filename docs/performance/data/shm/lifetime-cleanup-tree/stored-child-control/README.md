# Stored child reference control

An isolated experiment at `e36e97835167e7ae362f5c85419c736c3755827b` replaced each ObjectId + WeakHandle entry with a stored WlSurface + role ObjectId, while retaining the child's parent/role generation checks. Traversal, position application, snapshot pruning and reordering read the remembered child. The experiment did not change repository code. Final `ed9d779b` retains the backend lookup; its compositor tree implementation differs from e36 only by an explanatory comment.

Both backends ran the original 35 topology tests plus the same added allocation/size diagnostic in the canonical e36 root-flake shell on wx-workstation. Baselines passed 36/36. Prototypes passed 33/36, with exactly three failures:

| Existing assertion | Rust/system outcome | Scope |
| --- | --- | --- |
| Valid client destroys role then commits parent; parent hook must not visit child | pass/pass | No valid-client counterexample in this requested control |
| Backend destroy_object then traversal before deferred destruction callbacks | fail/fail | Server API robustness: stored child remains visible in this window |
| Backend set_object_data replacement then traversal | fail/fail | Backend API robustness: stored child still visits the historical left surface |
| Handle retains original weak storage size | fail/fail | Representation cost, not a behavioral failure |

Delayed old role position/order, destroyed child replacement, pending/current metadata cleanup and role-user-data drop controls passed. Non-test prototype library builds passed on both backends; the lookup method is retained only under cfg(test) to compile existing lookup diagnostics. Passes of that helper alone do not establish runtime equivalence. The two behavioral differences use compositor/backend APIs, rather than client protocol messages; these tests do not prove full valid-protocol equivalence.

| Bytes per entry, including Option slots | Rust | System |
| --- | ---: | ---: |
| Current ObjectId + WeakHandle | 40 | 48 |
| Proposed ObjectId + WlSurface | 88 | 104 |
| Increase | 48 | 56 |

The added diagnostic blocks a changed parent-order snapshot, destroys its child role and surface, dispatches teardown, and drops the fixture's explicit child handles. Pending/current orders each contain only the parent marker. A weak reference to the child's backend data is dead in both baselines, but remains live in both proposals until the old snapshot is unblocked/applied. Remembering the child therefore retains its surface data/cache allocation in queued snapshots beyond remove_child_metadata; the experiment shows deferred retention, not a permanent leak. The separate role-data allocation still drops. No RSS or proposal throughput claim is made.

The [runtime differences](handlers.diff), [traversal difference](tree.diff), and [identical diagnostic](diagnostics.rs) are retained. Full source, commands, compiler receipt, four test logs, two non-test library build logs and timestamps are in the durable control archive `sekka-r7-tree-proposal-evidence.tar.gz`, SHA256 `0f2bebe55437599a3ebb4ec96b06b77da95d59b42b78ad1f0ce0e9224817a1f4`. Historical f533 evidence remains separate from this control and the new ed9 timing.
