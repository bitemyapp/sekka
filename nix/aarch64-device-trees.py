"""Choose the device trees ARM media can apply by hardware ID.

Usage: aarch64-device-trees.py SYSTEMD_HWIDS KERNEL_DTBS BOARDS_JSON OUT

systemd-stub picks a tree by matching the machine's hardware IDs to a
`.hwids` entry, then that entry's `compatible` to the first compatible of a
bundled tree. This keeps each systemd hardware-ID entry whose compatible
names exactly one of the kernel's trees, adds Sekka's own boards, and writes:

- OUT/hwids/*.json: the entries the media's .hwids section holds;
- OUT/dtbs/<path>: the matching trees, at their paths among the kernel's;
- OUT/device-trees.json: for Genkan, each compatible's board or tree path;
- OUT/summary.txt: what matched, and the entries this kernel has no tree for.
"""

import json
from pathlib import Path
import shutil
import subprocess
import sys


def first_compatible(dtb):
    result = subprocess.run(['fdtget', '-t', 's', str(dtb), '/', 'compatible'],
                            capture_output=True, text=True)
    if result.returncode != 0:
        return None
    words = result.stdout.split()
    return words[0] if words else None


def main(systemd_hwids, kernel_dtbs, boards_json, out):
    systemd_hwids, kernel_dtbs, out = Path(systemd_hwids), Path(kernel_dtbs), Path(out)
    boards = json.loads(Path(boards_json).read_text())
    entries = {}
    for path in sorted(systemd_hwids.glob('*.json')):
        entry = json.loads(path.read_text())
        if entry.get('type') == 'devicetree' and 'compatible' in entry:
            entries[path.name] = entry
    wanted = {entry['compatible'] for entry in entries.values()}

    kernel_trees = {}
    for dtb in sorted(kernel_dtbs.rglob('*.dtb')):
        compatible = first_compatible(dtb)
        if compatible in wanted:
            kernel_trees.setdefault(compatible, []).append(dtb.relative_to(kernel_dtbs).as_posix())
    # Most Snapdragon laptops also have an -el2 tree, for Linux started at EL2
    # by a hypervisor shim, with the same compatible. Firmware starts Linux
    # at EL1 under Qualcomm's hypervisor, so the plain tree is the one to use.
    for compatible, paths in kernel_trees.items():
        plain = [p for p in paths if not p.endswith('-el2.dtb')]
        if len(plain) == 1:
            kernel_trees[compatible] = plain
    ambiguous = {c: paths for c, paths in kernel_trees.items() if len(paths) > 1}
    if ambiguous:
        raise SystemExit(f'compatibles with several kernel trees: {ambiguous}')

    board_compatibles = {board['compatible'] for board in boards}
    (out / 'hwids').mkdir(parents=True)
    (out / 'dtbs').mkdir()
    device_trees, matched, missing = {}, [], []
    for name, entry in entries.items():
        compatible = entry['compatible']
        if compatible in board_compatibles:
            continue
        if compatible not in kernel_trees:
            missing.append(f'{name}: {compatible}')
            continue
        relative = kernel_trees[compatible][0]
        device_trees[compatible] = relative
        target = out / 'dtbs' / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(kernel_dtbs / relative, target)
        (out / 'hwids' / name).write_text(json.dumps(entry, indent=4) + '\n')
        matched.append(f'{relative}: {compatible}')

    board_names = {}
    for board in boards:
        source = Path(board['source'])
        if first_compatible(source) != board['compatible']:
            raise SystemExit(f'{source} does not start with compatible {board["compatible"]}')
        entry = json.loads(Path(board['hwids']).read_text())
        if entry.get('compatible') != board['compatible'] or not entry.get('hwids'):
            raise SystemExit(f'{board["hwids"]} does not describe {board["compatible"]}')
        target = out / 'dtbs' / board['dtb']
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, target)
        (out / 'hwids' / f'sekka-{board["name"]}.json').write_text(json.dumps(entry, indent=4) + '\n')
        board_names[board['compatible']] = board['name']
        matched.append(f'{board["dtb"]}: {board["compatible"]} (Sekka board {board["name"]})')

    (out / 'device-trees.json').write_text(json.dumps(
        {'boards': board_names, 'deviceTrees': device_trees}, indent=2, sort_keys=True) + '\n')
    (out / 'summary.txt').write_text(
        f'{len(matched)} device trees by hardware ID:\n' + ''.join(f'  {m}\n' for m in matched)
        + f'{len(missing)} hardware-ID entries without a tree in this kernel:\n'
        + ''.join(f'  {m}\n' for m in missing))
    if not matched:
        raise SystemExit('no device tree matched any hardware-ID entry')


if __name__ == '__main__':
    main(*sys.argv[1:])
