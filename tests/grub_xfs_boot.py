import subprocess


def boot_grub_disk(qemu: str, image: str, marker: str, *, serial: str | None = None) -> None:
    if serial is None:
        # Preserve the IDE controller and SeaBIOS memory map of the regression
        # fixture, including its network option ROM. It boots only the disk.
        devices = ["-drive", f"file={image},format=qcow2,if=ide"]
    else:
        devices = [
            "-nic", "none",
            "-drive", f"file={image},format=qcow2,if=none,id=osdisk",
            "-device", f"virtio-blk-pci,drive=osdisk,serial={serial}",
        ]
    cmd = [
        qemu, "-enable-kvm", "-machine", "pc", "-m", "2048", "-vga", "std",
        "-display", "none", "-serial", "stdio", "-monitor", "none", "-no-reboot",
        *devices,
    ]
    try:
        result = subprocess.run(
            cmd,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=180,
        )
    except subprocess.TimeoutExpired as error:
        tail = (error.stdout or bytes())[-8000:].decode(errors="replace")
        raise AssertionError(f"{marker} boot timed out:\n{tail}") from error

    out = result.stdout
    print(f"SeaBIOS boot ({marker}) exit={result.returncode}")
    for line in out.splitlines():
        if "SEKKA_GRUB_XFS_BOOT_OK" in line or "installing the GRUB 2 boot loader" in line:
            print(line)
    print(out[-4000:])
    assert "invalid number of XFS root keys" not in out, out
    assert "invalid number of XFS extents" not in out, out
    assert "Kernel panic" not in out, out
    assert result.returncode == 0 and "Power down" in out, out
    assert f"SEKKA_GRUB_XFS_BOOT_OK marker={marker}" in out, out
