//! Ordering and partial-failure contracts for confirmed resize plans.
//! The backend is in memory; real filesystem coverage lives in the VM.
use tansu::app::Opening;
use tansu::backend::Backend;
use tansu::layout::Sel;
use tansu::mock::Mock;
use tansu::plan::Plan;
use tansu::run::{Outcome, Run, Status};

const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;
const DISK: &str = "/org/freedesktop/UDisks2/block_devices/sda";
const PART: &str = "/org/freedesktop/UDisks2/block_devices/sda3";

fn fixture(fs: &str, to: u64) -> (Mock, Run) {
    let (mock, _, run) = fixture_with_plan(fs, to);
    (mock, run)
}

fn fixture_with_plan(fs: &str, to: u64) -> (Mock, Plan, Run) {
    let mut state = (*Mock::default().snapshot()).clone();
    let block = state.blocks.iter_mut().find(|b| b.path == PART).unwrap();
    block.id_type = fs.into();
    if fs.is_empty() {
        block.filesystem = None;
        block.id_usage.clear();
    } else {
        let filesystem = block.filesystem.as_mut().unwrap();
        filesystem.mount_points.clear();
        filesystem.usage = None;
    }
    let mock = Mock::new(state);
    let mut plan = Plan::default();
    let layout = plan.preview(&mock.snapshot(), DISK).unwrap();
    let index = layout.segs.iter().position(|s| s.short_name() == "sda3").unwrap();
    let state = mock.snapshot();
    let chosen = layout.choose(&state, &Sel::of(&layout.segs[index]), &Opening::for_tests()).unwrap();
    plan.resize(layout.locate(&state, &chosen).unwrap(), to).unwrap();
    let run = Run::agree(&plan, &mock.snapshot());
    (mock, plan, run)
}

fn finish(mock: &Mock, run: &mut Run) -> Outcome {
    for _ in 0..20 {
        run.advance(mock);
        if let Some(outcome) = &run.outcome {
            return outcome.clone();
        }
    }
    panic!("in-memory resize did not finish");
}

#[test]
fn ext_resizes_check_before_changing_partition_or_filesystem() {
    for fs in ["ext2", "ext3", "ext4"] {
        for to in [120 * GIB, 160 * GIB] {
            let (mock, mut run) = fixture(fs, to);
            assert!(run.items[0].words.detail.contains("checked and repaired"));
            assert_eq!(finish(&mock, &mut run), Outcome::Done);
            let mut expected = vec!["Repair /dev/sda3".to_owned()];
            if to < 140 * GIB {
                expected.push(format!("ResizeFilesystem({}) /dev/sda3", to - MIB));
            }
            expected.push(format!("ResizePartition({to}) /dev/sda3"));
            expected.push("ResizeFilesystem(0) /dev/sda3".into());
            assert_eq!(mock.calls(), expected, "{fs}");
            let state = mock.snapshot();
            let block = state.block(PART).unwrap();
            assert_eq!(block.size, to);
            assert_eq!(block.filesystem.as_ref().unwrap().size, Some(to));
        }
    }
}

#[test]
fn other_filesystems_and_empty_partitions_do_not_get_ext_repair() {
    for fs in ["vfat", "ntfs", ""] {
        let (mock, mut run) = fixture(fs, 160 * GIB);
        assert_eq!(finish(&mock, &mut run), Outcome::Done);
        let mut expected = vec![format!("ResizePartition({}) /dev/sda3", 160 * GIB)];
        if !fs.is_empty() {
            expected.push("ResizeFilesystem(0) /dev/sda3".into());
        }
        assert_eq!(mock.calls(), expected, "{fs}");
    }
}

#[test]
fn a_failed_precheck_leaves_partition_and_filesystem_sizes_unchanged() {
    let (mock, mut run) = fixture("ext4", 160 * GIB);
    mock.fail_next("Repair", "e2fsck: filesystem cannot be repaired");
    assert!(matches!(finish(&mock, &mut run), Outcome::Failed { error, .. } if error.contains("cannot be repaired")));
    assert_eq!(mock.calls(), ["Repair /dev/sda3"]);
    let state = mock.snapshot();
    let block = state.block(PART).unwrap();
    assert_eq!(block.size, 140 * GIB);
    assert_eq!(block.filesystem.as_ref().unwrap().size, Some(140 * GIB));
    assert!(run.done_ids().is_empty());
}

#[test]
fn a_later_grow_failure_is_reported_with_partial_changes_retained() {
    let (mock, mut run) = fixture("ext4", 160 * GIB);
    mock.fail_next("ResizeFilesystem", "resize2fs: simulated write error");
    assert!(
        matches!(finish(&mock, &mut run), Outcome::Failed { error, .. } if error.contains("simulated write error"))
    );
    assert_eq!(
        mock.calls(),
        [
            "Repair /dev/sda3".to_owned(),
            format!("ResizePartition({}) /dev/sda3", 160 * GIB),
            "ResizeFilesystem(0) /dev/sda3".into()
        ]
    );
    let state = mock.snapshot();
    let block = state.block(PART).unwrap();
    assert_eq!(block.size, 160 * GIB, "partition enlargement is not rolled back");
    assert_eq!(block.filesystem.as_ref().unwrap().size, Some(140 * GIB));
    assert!(matches!(run.items[0].status, Status::Failed(_)));
    assert!(run.done_ids().is_empty(), "never report the partially completed operation as done");
}

#[test]
fn a_grow_that_stopped_part_way_can_be_applied_again() {
    let (mock, plan, mut run) = fixture_with_plan("ext4", 160 * GIB);
    mock.fail_next("ResizeFilesystem", "resize2fs: simulated write error");
    assert!(matches!(finish(&mock, &mut run), Outcome::Failed { .. }));
    // The partition grew and the filesystem didn't: the operation stays
    // pending, still taken as the one queued.
    let mut plan = plan;
    let state = mock.snapshot();
    assert!(plan.prune(&state).is_empty(), "it isn't dropped");
    assert!(plan.problems(&state).is_empty(), "nor refused at Apply");
    // Applying it again finishes it, rather than failing its check each time.
    let mut again = Run::agree(&plan, &state);
    assert_eq!(finish(&mock, &mut again), Outcome::Done);
    let state = mock.snapshot();
    let block = state.block(PART).unwrap();
    assert_eq!((block.size, block.filesystem.as_ref().unwrap().size), (160 * GIB, Some(160 * GIB)));
}

#[test]
fn a_partition_another_tool_resized_is_not_resized_from_the_size_queued() {
    // Queued: grow sda3 from 140 to 160 GiB. Before it runs, another tool
    // grows it, filesystem and all, past 160 GiB. Even within the MiB of
    // alignment tolerance, taking the size queued would move its end back
    // under the filesystem.
    for (fs, changed) in ["vfat", "ext4"]
        .into_iter()
        .flat_map(|fs| [160 * GIB + 512, 160 * GIB + MIB / 2, 160 * GIB + MIB, 200 * GIB].map(|size| (fs, size)))
    {
        let (mock, plan, mut run) = fixture_with_plan(fs, 160 * GIB);
        mock.edit(|s| {
            let block = s.blocks.iter_mut().find(|b| b.path == PART).unwrap();
            block.size = changed;
            block.partition.as_mut().unwrap().size = changed;
            block.filesystem.as_mut().unwrap().size = Some(changed);
        });
        // A run agreed to before the other tool's resize refuses at its
        // first step, and resizes nothing.
        let outcome = finish(&mock, &mut run);
        let state = mock.snapshot();
        let block = state.block(PART).unwrap();
        assert_eq!(
            (block.size, block.partition.as_ref().unwrap().size, block.filesystem.as_ref().unwrap().size),
            (changed, changed, Some(changed)),
            "{fs}: nothing was resized"
        );
        assert!(matches!(outcome, Outcome::Failed { error, .. } if error.contains("changed since")), "{fs}");
        assert_eq!(mock.calls().len(), 1, "{fs}: the first attempted step refuses");
        // The plan sees it too: refused at Apply, and dropped.
        let mut plan = plan;
        assert!(!plan.problems(&state).is_empty(), "{fs}: refused at Apply");
        assert_eq!(plan.prune(&state), ["Resize /dev/sda3"], "{fs}: dropped from the plan");
    }
}

/// An optimal I/O size over 1 MiB, as a RAID volume's stripe or a network
/// disk's object size can be: UDisks aligns a resized partition's size up to
/// it. (The 32 MiB less a sector that some USB bridges report is not one:
/// libfdisk takes that for the controller's mistake.)
const GRAIN: u64 = 4 * MIB;

/// Where UDisks ends a partition asked to be `to` bytes on such a disk.
fn landed(to: u64) -> u64 {
    to.next_multiple_of(GRAIN)
}

#[test]
fn a_partition_udisks_ends_past_the_size_asked_for_still_gets_its_filesystem_fitted() {
    // A size a MiB past a multiple of 4 MiB ends the partition 3 MiB past
    // it, growing or shrinking: more than the MiB of alignment a resize is
    // held to. The filesystem follows the partition to where the run's own
    // partition step left it, without waiting for a size UDisks will never
    // report.
    for fs in ["vfat", "ext4"] {
        for to in [160 * GIB + MIB, 120 * GIB + MIB] {
            let (mock, mut run) = fixture(fs, to);
            mock.align_resizes(GRAIN);
            assert_eq!(landed(to) - to, 3 * MIB);
            assert_eq!(finish(&mock, &mut run), Outcome::Done, "{fs} to {to}");
            let calls = mock.calls();
            assert_eq!(
                calls[calls.len() - 2..],
                [format!("ResizePartition({to}) /dev/sda3"), "ResizeFilesystem(0) /dev/sda3".into()],
                "{fs} to {to}"
            );
            let state = mock.snapshot();
            let block = state.block(PART).unwrap();
            assert_eq!(
                (block.size, block.filesystem.as_ref().unwrap().size),
                (landed(to), Some(landed(to))),
                "{fs} to {to}"
            );
            assert_eq!(run.done_ids().len(), 1, "{fs} to {to}");
        }
    }
}

#[test]
fn a_partition_another_tool_resized_is_refused_where_udisks_aligns_sizes_too() {
    // The same disk, and another tool's resize to just where this one would
    // have ended: still refused at the first step, with nothing resized.
    for fs in ["vfat", "ext4"] {
        let (mock, plan, mut run) = fixture_with_plan(fs, 160 * GIB + MIB);
        mock.align_resizes(GRAIN);
        let changed = landed(160 * GIB + MIB);
        mock.edit(|s| {
            let block = s.blocks.iter_mut().find(|b| b.path == PART).unwrap();
            block.size = changed;
            block.partition.as_mut().unwrap().size = changed;
            block.filesystem.as_mut().unwrap().size = Some(changed);
        });
        let outcome = finish(&mock, &mut run);
        assert!(matches!(outcome, Outcome::Failed { error, .. } if error.contains("changed since")), "{fs}");
        assert_eq!(mock.calls().len(), 1, "{fs}: the first attempted step refuses");
        let state = mock.snapshot();
        assert_eq!(state.block(PART).unwrap().size, changed, "{fs}: nothing was resized");
        let mut plan = plan;
        assert_eq!(plan.prune(&state), ["Resize /dev/sda3"], "{fs}: dropped from the plan");
    }
}

#[test]
fn a_grow_past_the_size_asked_for_that_stopped_part_way_is_dropped_not_run_again() {
    // The partition step ended the partition past the size queued, and the
    // filesystem step failed. A later run can't tell that size from another
    // tool's resize, so the operation is dropped rather than applied again
    // from a size the partition no longer has: the person queues the resize
    // anew, from the partition as it stands.
    let (mock, plan, mut run) = fixture_with_plan("ext4", 160 * GIB + MIB);
    mock.align_resizes(GRAIN);
    mock.fail_next("ResizeFilesystem", "resize2fs: simulated write error");
    assert!(
        matches!(finish(&mock, &mut run), Outcome::Failed { error, .. } if error.contains("simulated write error"))
    );
    let state = mock.snapshot();
    let block = state.block(PART).unwrap();
    assert_eq!((block.size, block.filesystem.as_ref().unwrap().size), (landed(160 * GIB + MIB), Some(140 * GIB)));
    assert!(run.done_ids().is_empty());
    let mut plan = plan;
    assert_eq!(plan.prune(&state), ["Resize /dev/sda3"]);
}
