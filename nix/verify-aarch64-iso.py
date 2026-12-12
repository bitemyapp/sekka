"""Verify the USB partition layout, optical boot record and boot path of the finished ISO."""

import filecmp
import json
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import uuid
import zlib


def require(condition, message):
    if not condition:
        raise ValueError(message)


def verify(path, label, *compatibles):
    with path.open("rb") as image:
        def read_at(offset, size):
            image.seek(offset)
            data = image.read(size)
            require(len(data) == size, f"short read at {offset}")
            return data

        def gpt(lba):
            header = bytearray(read_at(lba * 512, 92))
            require(header[:8] == b"EFI PART", "missing GPT signature")
            length, crc = struct.unpack_from("<II", header, 12)
            require(length == len(header), "unexpected GPT header size")
            struct.pack_into("<I", header, 16, 0)
            require(zlib.crc32(header) == crc, "GPT header checksum mismatch")
            self_lba, other_lba = struct.unpack_from("<QQ", header, 24)
            require(self_lba == lba, "incorrect GPT header location")
            table_lba, count, size, crc = struct.unpack_from("<QIII", header, 72)
            require(size == 128 and 2 <= count <= 1024, "invalid GPT table dimensions")
            entries = read_at(table_lba * 512, count * size)
            require(zlib.crc32(entries) == crc, "GPT entry checksum mismatch")
            parts = []
            for pos in range(0, len(entries), size):
                guid = uuid.UUID(bytes_le=entries[pos:pos + 16])
                if guid.int:
                    start, end = struct.unpack_from("<QQ", entries, pos + 32)
                    parts.append((str(guid), start, end))
            return other_lba, parts

        mbr = read_at(0, 512)
        require(mbr[510:] == b"\x55\xaa" and mbr[450] == 0xEE, "missing protective MBR")
        last_lba = path.stat().st_size // 512 - 1
        backup, parts = gpt(1)
        require(backup == last_lba and gpt(backup) == (1, parts), "backup GPT mismatch")
        require(len(parts) == 2, "expected ISO data and EFI System partitions")
        _, data_start, data_end = parts[0]
        esp_type, esp_start, esp_end = parts[1]
        require(32 < data_start <= data_end < esp_start <= esp_end < backup,
                "invalid or overlapping ISO and ESP extents")
        require(esp_type == "c12a7328-f81f-11d2-ba4b-00a0c93ec93b", "expected EFI System GUID")
        for offset in (0, data_start * 512):
            pvd = read_at(offset + 16 * 2048, 2048)
            require(pvd[:7] == b"\x01CD001\x01", "expected ISO9660 primary volume descriptor")
            require(pvd[40:72].decode("ascii").rstrip() == label, "unexpected ISO volume label")

        boot = read_at(17 * 2048, 2048)
        require(boot[:7] == b"\x00CD001\x01" and boot[7:30] == b"EL TORITO SPECIFICATION",
                "missing El Torito boot record")
        catalog_lba, = struct.unpack_from("<I", boot, 71)
        catalog = read_at(catalog_lba * 2048, 64)
        require(catalog[:2] == b"\x01\xef" and catalog[30:34] == b"\x55\xaa\x88\x00",
                "expected a bootable no-emulation EFI catalog entry")
        optical_start, = struct.unpack_from("<I", catalog, 40)
        require(optical_start * 2048 == esp_start * 512, "optical boot points outside the ESP")

    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        esp = f"{path}@@{esp_start * 512}"
        loader = root / "BOOTAA64.EFI"
        subprocess.run(["mcopy", "-i", esp, "::/EFI/BOOT/BOOTAA64.EFI", loader], check=True)
        require_aa64_application(loader.read_bytes(), "EFI/BOOT/BOOTAA64.EFI")
        layout = {"iso_label": label, "iso_start_lba512": data_start, "esp_start_lba512": esp_start,
                  "eltorito_start_lba2048": optical_start, "efi_loader": "EFI/BOOT/BOOTAA64.EFI"}
        menu = subprocess.run(["xorriso", "-osirrox", "on", "-indev", path,
                               "-extract", "/EFI/BOOT/grub.cfg", root / "iso.cfg"],
                              capture_output=True)
        if menu.returncode != 0 or not (root / "iso.cfg").exists():
            require(not compatibles, "the installer image has no GRUB menu")
            return layout
        layout["images"] = verify_menu(path, esp, root, compatibles)
    return layout


def require_aa64_application(data, name):
    require(data[:2] == b"MZ", f"{name}: invalid EFI executable")
    pe, = struct.unpack_from("<I", data, 0x3C)
    require(data[pe:pe + 4] == b"PE\0\0", f"{name}: invalid PE signature")
    machine, = struct.unpack_from("<H", data, pe + 4)
    magic, = struct.unpack_from("<H", data, pe + 24)
    subsystem, = struct.unpack_from("<H", data, pe + 24 + 68)
    require((machine, magic, subsystem) == (0xAA64, 0x20B, 10), f"{name}: expected an AA64 EFI application")
    return pe


def pe_sections(data, name):
    pe = require_aa64_application(data, name)
    count, = struct.unpack_from("<H", data, pe + 6)
    optional_size, = struct.unpack_from("<H", data, pe + 20)
    table = pe + 24 + optional_size
    sections = []
    for index in range(count):
        header = table + 40 * index
        section = data[header:header + 8].rstrip(b"\0").decode("ascii", "replace")
        virtual_size, _, raw_size, raw_offset = struct.unpack_from("<IIII", data, header + 8)
        sections.append((section, data[raw_offset:raw_offset + min(virtual_size, raw_size)]))
    return sections


def verify_menu(path, esp, root, compatibles):
    # Both copies of the menu, and GRUB's smbios module beside each.
    subprocess.run(["mcopy", "-i", esp, "::/EFI/BOOT/grub.cfg", root / "esp.cfg"], check=True)
    require(filecmp.cmp(root / "iso.cfg", root / "esp.cfg", shallow=False),
            "the ISO and ESP GRUB menus differ")
    subprocess.run(["mcopy", "-i", esp, "::/EFI/BOOT/arm64-efi/smbios.mod", root / "esp-smbios.mod"], check=True)
    subprocess.run(["xorriso", "-osirrox", "on", "-indev", path, "-extract",
                    "/EFI/BOOT/arm64-efi/smbios.mod", root / "iso-smbios.mod"], check=True)
    require(filecmp.cmp(root / "esp-smbios.mod", root / "iso-smbios.mod", shallow=False),
            "the ISO and ESP smbios modules differ")
    menu = (root / "iso.cfg").read_text()
    lines = [line.split() for line in menu.splitlines()]
    require("insmod smbios; then" in menu, "the menu does not load the smbios module")
    require(not any(words[:1] in (["linux"], ["initrd"], ["devicetree"]) for words in lines),
            "an entry still starts a kernel without its unified kernel image")
    targets = [words[1] for words in lines if words[:1] == ["chainloader"]]
    require(targets, "no entry starts a unified kernel image")
    images = {}
    for index, target in enumerate(dict.fromkeys(targets)):
        local = root / f"image-{index}.efi"
        subprocess.run(["xorriso", "-osirrox", "on", "-indev", path, "-extract", target, local], check=True)
        sections = pe_sections(local.read_bytes(), target)
        names = [name for name, _ in sections]
        for needed in (".linux", ".initrd", ".hwids"):
            require(names.count(needed) == 1, f"{target}: expected one {needed} section")
        require(".cmdline" not in names, f"{target}: GRUB passes the command line, so it must not be built in")
        found = []
        for name, content in sections:
            if name == ".dtbauto":
                dtb = root / f"image-{index}-{len(found)}.dtb"
                dtb.write_bytes(content)
                compatible = subprocess.check_output(["fdtget", "-t", "s", dtb, "/", "compatible"], text=True)
                found.append(compatible.split()[0])
        require(found, f"{target}: no device trees")
        images[target] = {"device_trees": len(found), "compatibles": sorted(found)}
    default = images[targets[0]]["compatibles"]
    missing = sorted(set(compatibles) - set(default))
    require(not missing, f"the default entry's image lacks device trees for {missing}")
    return images


if __name__ == "__main__":
    print(json.dumps(verify(Path(sys.argv[1]), *sys.argv[2:])))
