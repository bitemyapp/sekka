"""Verify PipeWire ACP line-out/headphones Auto-Mute handling and WirePlumber runtime lookup."""

import argparse
from collections.abc import Iterator
import configparser
import ctypes
import os
from pathlib import Path
import subprocess
import sys


def acp_lines(path: Path) -> Iterator[str]:
    for line in path.read_text().splitlines(keepends=True):
        if line.startswith(".include "):
            yield from acp_lines(path.parent / line.split(maxsplit=1)[1].strip())
        else:
            yield line


def read_acp(path: Path) -> configparser.ConfigParser:
    config = configparser.ConfigParser(interpolation=None, strict=False, delimiters=("=",))
    config.read_file(acp_lines(path), source=str(path))
    return config


def acp_sections_dict(config: configparser.ConfigParser) -> dict[str, dict[str, str]]:
    return {section: dict(config.items(section)) for section in config.sections()}


def probe_loaded_spa_alsa(wireplumber: Path) -> list[str]:
    """Load libwireplumber -> libpipewire and ask SPA to load the ALSA module, returning mapped libspa-alsa paths."""
    libwp = ctypes.CDLL(str(wireplumber / "lib/libwireplumber-0.5.so.0"), mode=ctypes.RTLD_GLOBAL)
    # libwireplumber pulls in libpipewire via DT_NEEDED; resolve PipeWire symbols from the global namespace.
    libpw = ctypes.CDLL(None)
    libpw.pw_init.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
    libpw.pw_init.restype = None
    libpw.pw_main_loop_new.argtypes = [ctypes.c_void_p]
    libpw.pw_main_loop_new.restype = ctypes.c_void_p
    libpw.pw_main_loop_get_loop.argtypes = [ctypes.c_void_p]
    libpw.pw_main_loop_get_loop.restype = ctypes.c_void_p
    libpw.pw_context_new.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t]
    libpw.pw_context_new.restype = ctypes.c_void_p
    libpw.pw_context_add_spa_lib.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_char_p]
    libpw.pw_context_add_spa_lib.restype = ctypes.c_int
    libpw.pw_context_load_spa_handle.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_void_p]
    libpw.pw_context_load_spa_handle.restype = ctypes.c_void_p

    _ = libwp
    libpw.pw_init(None, None)
    main_loop = libpw.pw_main_loop_new(None)
    assert main_loop, "pw_main_loop_new returned NULL"
    loop = libpw.pw_main_loop_get_loop(main_loop)
    assert loop, "pw_main_loop_get_loop returned NULL"
    ctx = libpw.pw_context_new(loop, None, 0)
    assert ctx, "pw_context_new returned NULL"
    assert libpw.pw_context_add_spa_lib(ctx, b"api.alsa.*", b"alsa/libspa-alsa") == 0
    # api.alsa.enum.udev is in libspa-alsa.so and initializes cleanly even without hardware sound cards.
    handle = libpw.pw_context_load_spa_handle(ctx, b"api.alsa.enum.udev", None)
    assert handle, "pw_context_load_spa_handle(api.alsa.enum.udev) returned NULL"

    maps = Path("/proc/self/maps").read_text().splitlines()
    return sorted({line.split()[-1] for line in maps if "libspa-alsa.so" in line})


def run_spa_probe(wireplumber: Path, spa_plugin_dir: str | None) -> list[str]:
    env = dict(os.environ)
    env.pop("SPA_PLUGIN_DIR", None)
    env.pop("ACP_PATHS_DIR", None)
    env.pop("ACP_PROFILES_DIR", None)
    if spa_plugin_dir is not None:
        env["SPA_PLUGIN_DIR"] = spa_plugin_dir
    out = subprocess.check_output(
        [sys.executable, __file__, "--probe-spa-loader", "--wireplumber", str(wireplumber)],
        env=env,
        text=True,
    )
    return [line.strip() for line in out.splitlines() if line.strip()]


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--probe-spa-loader", action="store_true")
    parser.add_argument("--pipewire", type=Path)
    parser.add_argument("--wireplumber", required=True, type=Path)
    parser.add_argument("--unpatched-pipewire", type=Path)
    parser.add_argument("--wireplumber-closure", type=Path)
    args = parser.parse_args()

    if args.probe_spa_loader:
        for path in probe_loaded_spa_alsa(args.wireplumber):
            print(path)
        return

    assert args.pipewire and args.unpatched_pipewire and args.wireplumber_closure

    patched_paths = args.pipewire / "share/alsa-card-profile/mixer/paths"
    unpatched_paths = args.unpatched_pipewire / "share/alsa-card-profile/mixer/paths"

    # 1. Exact ACP section diff for analog-output-lineout.conf: only Auto-Mute Mode added.
    patched_lineout = acp_sections_dict(read_acp(patched_paths / "analog-output-lineout.conf"))
    unpatched_lineout = acp_sections_dict(read_acp(unpatched_paths / "analog-output-lineout.conf"))
    assert "Element Auto-Mute Mode" not in unpatched_lineout, (
        "upstream PipeWire now handles Auto-Mute Mode in analog-output-lineout.conf; "
        "check whether Sekka's patch can be dropped"
    )
    expected_lineout = dict(unpatched_lineout)
    expected_lineout["Element Auto-Mute Mode"] = {"enumeration": "select"}
    expected_lineout["Option Auto-Mute Mode:Disabled"] = {"name": "analog-output-lineout"}
    assert patched_lineout == expected_lineout, (
        "patched analog-output-lineout.conf drifted from expected diff:\n"
        f"added={set(patched_lineout) - set(unpatched_lineout)}\n"
        f"removed={set(unpatched_lineout) - set(patched_lineout)}"
    )

    # 2. Exact ACP section diffs for analog-output-headphones.conf and
    #    analog-output-headphones-2.conf: restore Auto-Mute Mode on
    #    Line Out -> Headphones / Headphones 2 transitions (including dual-jack
    #    cards with shared Headphone+LO switches).
    for filename, opt_name in [
        ("analog-output-headphones.conf", "analog-output-headphones"),
        ("analog-output-headphones-2.conf", "analog-output-headphones-2"),
    ]:
        patched_hp = acp_sections_dict(read_acp(patched_paths / filename))
        unpatched_hp = acp_sections_dict(read_acp(unpatched_paths / filename))
        assert "Element Auto-Mute Mode" not in unpatched_hp, (
            f"upstream PipeWire now handles Auto-Mute Mode in {filename}; "
            "retire that hunk of Sekka's patch"
        )
        expected_hp = dict(unpatched_hp)
        expected_hp["Element Auto-Mute Mode"] = {"enumeration": "select"}
        expected_hp["Option Auto-Mute Mode:Line Out+Speaker"] = {
            "name": opt_name,
            "priority": "20",
        }
        expected_hp["Option Auto-Mute Mode:Enabled"] = {
            "name": opt_name,
            "priority": "10",
        }
        assert patched_hp == expected_hp, (
            f"patched {filename} drifted from expected diff:\n"
            f"added={set(patched_hp) - set(unpatched_hp)}\n"
            f"removed={set(unpatched_hp) - set(patched_hp)}"
        )

    # 3. Closure isolation: sekka-wireplumber's full runtime closure must include
    #    sekka-pipewire-daemon and must not reference unpatched pkgs.pipewire.
    patched_pw = str(args.pipewire)
    unpatched_pw = str(args.unpatched_pipewire)
    closure_text = args.wireplumber_closure.read_text()
    assert patched_pw in closure_text, f"wireplumber closure missing patched pipewire {patched_pw}"
    assert unpatched_pw not in closure_text, f"wireplumber closure still pulls in unpatched pipewire {unpatched_pw}"

    # 4. ELF RUNPATH checks across bin/wireplumber, libwireplumber, and WirePlumber modules.
    wp_bin = args.wireplumber / "bin/wireplumber"
    wp_lib = args.wireplumber / "lib/libwireplumber-0.5.so.0"
    wp_modules = sorted((args.wireplumber / "lib/wireplumber-0.5").glob("*.so"))
    assert wp_modules, "expected WirePlumber module .so files under lib/wireplumber-0.5"
    for elf in [wp_bin, wp_lib]:
        dynamic = subprocess.check_output(["readelf", "-d", str(elf)], text=True)
        assert f"{patched_pw}/lib" in dynamic, f"{elf} RUNPATH missing patched pipewire:\n{dynamic}"
        assert unpatched_pw not in dynamic, f"{elf} RUNPATH still references unpatched pipewire:\n{dynamic}"
    for module in wp_modules:
        dynamic = subprocess.check_output(["readelf", "-d", str(module)], text=True)
        assert unpatched_pw not in dynamic, f"{module} RUNPATH still references unpatched pipewire:\n{dynamic}"

    # 5. Embedded plugin and ACP paths in libpipewire and libspa-alsa.
    libpw_bytes = (args.pipewire / "lib/libpipewire-0.3.so.0").read_bytes()
    assert f"{patched_pw}/lib/spa-0.2".encode() in libpw_bytes, "libpipewire missing patched SPA plugin dir"
    spa_bytes = (args.pipewire / "lib/spa-0.2/alsa/libspa-alsa.so").read_bytes()
    assert f"{patched_pw}/share/alsa-card-profile/mixer".encode() in spa_bytes, (
        "libspa-alsa.so missing patched ACP data dir"
    )

    # 6. Hardware-free runtime SPA loader probe: verifies libwireplumber -> libpipewire
    #    actually loads the patched libspa-alsa.so under the clean service environment,
    #    and negative-controls it with SPA_PLUGIN_DIR pointing at stock PipeWire.
    expected_spa = f"{patched_pw}/lib/spa-0.2/alsa/libspa-alsa.so"
    stock_spa = f"{unpatched_pw}/lib/spa-0.2/alsa/libspa-alsa.so"
    loaded_default = run_spa_probe(args.wireplumber, spa_plugin_dir=None)
    assert loaded_default == [expected_spa], (
        f"expected runtime SPA loader to map {expected_spa}, got {loaded_default}"
    )
    loaded_stock = run_spa_probe(args.wireplumber, spa_plugin_dir=f"{unpatched_pw}/lib/spa-0.2")
    assert loaded_stock == [stock_spa], (
        f"negative control failed: expected SPA_PLUGIN_DIR override to map {stock_spa}, got {loaded_stock}"
    )


if __name__ == "__main__":
    main()
