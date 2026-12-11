"""Make every ARM GRUB entry start its configuration's unified kernel image.

Usage: aarch64-grub.py GRUB_CFG UKIS_JSON BOARDS_JSON

Nixpkgs writes `linux IMAGE ARGS` then `initrd INITRD` in each entry. Each
pair becomes `chainloader UKI ARGS $sekka_board_args`, where UKIS_JSON maps
"IMAGE INITRD" to the UKI's path on the medium. systemd-stub in the UKI
applies the device tree the machine's hardware IDs name. GRUB sets
sekka_board_args from SMBIOS, so a board's kernel arguments (BOARDS_JSON)
apply only on that board. A copy of the first entry, "Show boot messages",
keeps the kernel's messages on the firmware's framebuffer from the start,
without the splash, so a machine that resets during boot shows where.
"""

import json
from pathlib import Path
import re
import sys

MESSAGES = 'plymouth.enable=0 loglevel=7 earlycon=efifb keep_bootcon'
GRUB_WORD = re.compile(r'^[A-Za-z0-9 _.,=/#+:-]*$')


def grub_string(value):
    if not GRUB_WORD.fullmatch(value):
        raise ValueError(f'unexpected character for a GRUB string: {value!r}')
    return f'"{value}"'


def board_block(boards, indent):
    lines = [
        '# Kernel arguments for the boards in nix/aarch64-boards.nix, on those boards only.',
        'set sekka_board_args=""',
        'if insmod smbios; then',
        '  smbios --type 1 --get-string 4 --set sekka_manufacturer',
        '  smbios --type 1 --get-string 5 --set sekka_product',
    ]
    for board in boards:
        if not board['args']:
            continue
        lines += [
            f'  if [ "$sekka_manufacturer" = {grub_string(board["manufacturer"])} '
            f'-a "$sekka_product" = {grub_string(board["product"])} ]; then',
            f'    set sekka_board_args={grub_string(" ".join(board["args"]))}',
            '  fi',
        ]
    lines += ['fi', 'export sekka_board_args']
    return ''.join(f'{indent}{line}\n' for line in lines)


def rewrite(menu, ukis, boards):
    lines = menu.splitlines(keepends=True)
    out = []
    replaced = 0
    first_entry = None
    inserted_block = False
    i = 0
    while i < len(lines):
        line = lines[i]
        words = line.split()
        indent = line[:len(line) - len(line.lstrip())]
        if words and words[0] == 'menuentry' and not inserted_block:
            out.append(board_block(boards, indent))
            inserted_block = True
        if words and words[0] in ('devicetree', 'initrd'):
            raise ValueError(f'unpaired {words[0]} line: {line.strip()}')
        if words and words[0] == 'linux':
            following = lines[i + 1].split() if i + 1 < len(lines) else []
            if len(words) < 2 or len(following) != 2 or following[0] != 'initrd':
                raise ValueError(f'linux line without its initrd: {line.strip()}')
            key = f'{words[1]} {following[1]}'
            if key not in ukis:
                raise ValueError(f'no unified kernel image for {key}')
            arguments = line.strip().split(None, 2)[2] if len(words) > 2 else ''
            out.append(f'{indent}chainloader {ukis[key]} {arguments} $sekka_board_args\n')
            replaced += 1
            i += 2
            continue
        out.append(line)
        if words and words[0] == 'menuentry' and first_entry is None:
            first_entry = len(out) - 1
        i += 1
    if not replaced or first_entry is None:
        raise ValueError('no boot entries found')

    # The first entry, again, with its messages on screen.
    depth, end = 0, None
    for j in range(first_entry, len(out)):
        depth += out[j].count('{') - out[j].count('}')
        if depth == 0:
            end = j
            break
    entry = out[first_entry:end + 1]
    title = re.match(r"(\s*menuentry ')([^']*)(')", entry[0])
    if title is None:
        raise ValueError(f'unexpected entry title: {entry[0].strip()}')
    copy = [entry[0][:title.start(2)] + 'Show boot messages | ' + title.group(2) + entry[0][title.end(2):]]
    loaders = 0
    for line in entry[1:]:
        if line.split()[:1] == ['chainloader']:
            line = line.rstrip('\n') + f' {MESSAGES}\n'
            loaders += 1
        copy.append(line)
    if loaders != 1:
        raise ValueError('the first entry should start one image')
    out[end + 1:end + 1] = copy
    return ''.join(out), replaced


def main(cfg, ukis_json, boards_json):
    cfg = Path(cfg)
    menu, replaced = rewrite(cfg.read_text(), json.loads(Path(ukis_json).read_text()),
                             json.loads(Path(boards_json).read_text()))
    cfg.write_text(menu)
    print(f'{replaced} entries start a unified kernel image')


if __name__ == '__main__':
    main(*sys.argv[1:])
