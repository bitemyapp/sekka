"""Verify the USB partition layout and optical boot record on the finished ISO."""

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


def verify(path, label, *board_files):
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
        loader = Path(tmp) / "BOOTAA64.EFI"
        subprocess.run(["mcopy", "-i", f"{path}@@{esp_start * 512}",
                        "::/EFI/BOOT/BOOTAA64.EFI", loader], check=True)
        data = loader.read_bytes()
        if board_files:
            kernel, initrd = board_files
            root = Path(tmp)
            # Compare the final ISO's board kernel, stage 1 and GRUB configs
            # with the selected specialisation and the removable-media ESP.
            subprocess.run(["xorriso", "-osirrox", "on", "-indev", path,
                            "-extract", "/EFI/BOOT/grub.cfg", root / "iso.cfg",
                            "-extract", "/boot/dtb/qcom/glymur-asus-ascent-qn10.dtb", root / "board.dtb",
                            "-extract", f"/boot/{kernel}", root / "kernel",
                            "-extract", f"/boot/{initrd}", root / "initrd"], check=True)
            subprocess.run(["mcopy", "-i", f"{path}@@{esp_start * 512}",
                            "::/EFI/BOOT/grub.cfg", root / "esp.cfg"], check=True)
            for actual, expected in [("iso.cfg", root / "esp.cfg"), ("kernel", kernel), ("initrd", initrd)]:
                require(filecmp.cmp(root / actual, expected, shallow=False),
                        f"ASUS boot file mismatch: {actual}")
            compatible = subprocess.check_output(["fdtget", root / "board.dtb", "/", "compatible"], text=True)
            require(compatible.split() == ["asus,ascent-qn10", "qcom,glymur"], "unexpected ASUS DTB")
    require(data[:2] == b"MZ", "invalid EFI executable")
    pe, = struct.unpack_from("<I", data, 0x3C)
    require(data[pe:pe + 4] == b"PE\0\0", "invalid PE signature")
    machine, = struct.unpack_from("<H", data, pe + 4)
    magic, = struct.unpack_from("<H", data, pe + 24)
    subsystem, = struct.unpack_from("<H", data, pe + 24 + 68)
    require((machine, magic, subsystem) == (0xAA64, 0x20B, 10), "expected an AA64 EFI application")
    return {"iso_label": label, "iso_start_lba512": data_start, "esp_start_lba512": esp_start,
            "eltorito_start_lba2048": optical_start, "efi_loader": "EFI/BOOT/BOOTAA64.EFI"}


if __name__ == "__main__":
    print(json.dumps(verify(Path(sys.argv[1]), *sys.argv[2:])))
