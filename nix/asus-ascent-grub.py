"""Add the ASUS Ascent DTB only to entries for the board's live system."""

from pathlib import Path
import sys


def add_device_tree(menu, kernel, initrd, init, dtb):
    marker = "sekka.board=asus-ascent-qn10"
    lines = menu.splitlines(keepends=True)
    first_boot = True
    board_entry = False
    found = 0
    for number, line in enumerate(lines):
        words = line.split()
        if not words:
            continue
        if words[0] == "menuentry":
            board_entry = "ASUS Ascent QN10 |" in line
        if words[0] != "linux":
            continue
        if board_entry != (marker in words):
            raise ValueError("ASUS menu label and kernel board argument disagree")
        if board_entry:
            if first_boot or words[1] != kernel or init not in words:
                raise ValueError("ASUS entry must use the board kernel and system after the generic default")
            if number + 1 >= len(lines) or lines[number + 1].split() != ["initrd", initrd]:
                raise ValueError("ASUS menu entry has an unexpected initrd")
            indent = line[:len(line) - len(line.lstrip())]
            lines[number] = f"{line}{indent}devicetree {dtb}\n"
            found += 1
        first_boot = False
    if not found:
        raise ValueError("no ASUS Ascent QN10 GRUB entry")
    return "".join(lines)


if __name__ == "__main__":
    cfg = Path(sys.argv[1])
    cfg.write_text(add_device_tree(cfg.read_text(), *sys.argv[2:]))
