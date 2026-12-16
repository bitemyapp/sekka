"""Real Qt 6 dialogs in an Aizome session: Hako portal chooser and gtk3 fallback."""

import json
import shlex
import time


def user(command):
    return machine.succeed(
        "su - alice -c "
        + shlex.quote(
            "export XDG_RUNTIME_DIR=/run/user/1000; "
            "export DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus; "
            "export WAYLAND_DISPLAY=$(ls /run/user/1000 | grep -m1 '^wayland-[0-9]*$'); "
            "export AIZOME_SOCKET=/run/user/1000/aizome.$WAYLAND_DISPLAY.sock; "
            + command
        )
    )


def windows():
    return json.loads(user("aizomectl --json windows"))["windows"]


def until(description, check, timeout=30):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = check()
        if result:
            return result
        time.sleep(0.2)
    machine.screenshot("failed")
    print("windows:", windows())
    raise AssertionError(description)


def spawn_probe(mode, directory, out_path, log_path, rc_path, extra_env=""):
    cmd = (
        f"{extra_env} qt-file-chooser-probe {shlex.quote(mode)} "
        f"{shlex.quote(directory)} {shlex.quote(out_path)} "
        f">{shlex.quote(log_path)} 2>&1; echo $? > {shlex.quote(rc_path)}"
    )
    user(f"aizomectl spawn -- sh -c {shlex.quote(cmd)}")


machine.start()
machine.wait_until_succeeds("pgrep -u alice -x aizome-shell", timeout=120)

with subtest("session exports QT_QPA_PLATFORMTHEME=xdgdesktopportal and GSettings schemas"):
    shell_env = machine.succeed(
        "tr '\\0' '\\n' < /proc/$(pgrep -u alice -x aizome-shell)/environ"
    )
    assert "QT_QPA_PLATFORMTHEME=xdgdesktopportal" in shell_env, shell_env
    xdg_data_dirs = next(
        (line.split("=", 1)[1] for line in shell_env.splitlines() if line.startswith("XDG_DATA_DIRS=")),
        "",
    )
    assert "gsettings-schemas/gtk+3-" in xdg_data_dirs, xdg_data_dirs
    assert "gsettings-schemas/gsettings-desktop-schemas-" in xdg_data_dirs, xdg_data_dirs

machine.succeed("install -d -o alice -g users /home/alice/Docs /home/alice/Music")
machine.succeed("install -o alice -g users /dev/null /home/alice/Docs/note.txt")

with subtest("Qt 6 follows Aizome Night color scheme via Settings portal"):
    spawn_probe(
        "scheme",
        "/home/alice/Docs",
        "/tmp/qt-scheme.out",
        "/tmp/qt-scheme.log",
        "/tmp/qt-scheme.rc",
    )
    machine.wait_until_succeeds("test -s /tmp/qt-scheme.rc", timeout=30)
    rc = machine.succeed("cat /tmp/qt-scheme.rc").strip()
    output = machine.succeed("cat /tmp/qt-scheme.log")
    scheme = machine.succeed("cat /tmp/qt-scheme.out").strip()
    assert rc == "0", f"rc={rc}, output={output}"
    assert scheme == "dark", f"scheme={scheme!r}, output={output}"

with subtest("Qt 6 Open File uses Hako's portal chooser and returns the selected file"):
    spawn_probe(
        "open",
        "/home/alice/Docs",
        "/tmp/qt-open.out",
        "/tmp/qt-open.log",
        "/tmp/qt-open.rc",
    )
    chooser = until(
        "focused org.aizome.FileChooser for Open File",
        lambda: next(
            (w for w in windows() if w["app_id"] == "org.aizome.FileChooser" and w.get("focused")),
            None,
        ),
    )
    print("open chooser:", chooser)
    time.sleep(0.3)
    user("aizomectl input key Down")
    time.sleep(0.3)
    user("aizomectl input key Return")
    machine.wait_until_succeeds("test -s /tmp/qt-open.rc", timeout=30)
    rc = machine.succeed("cat /tmp/qt-open.rc").strip()
    output = machine.succeed("cat /tmp/qt-open.log")
    chosen = machine.succeed("cat /tmp/qt-open.out").strip()
    assert rc == "0", f"rc={rc}, output={output}"
    assert chosen == "/home/alice/Docs/note.txt", f"chosen={chosen!r}, output={output}"

with subtest("Qt 6 Choose Folder uses Hako's portal chooser and returns the folder"):
    spawn_probe(
        "folder",
        "/home/alice/Music",
        "/tmp/qt-folder.out",
        "/tmp/qt-folder.log",
        "/tmp/qt-folder.rc",
    )
    chooser = until(
        "focused org.aizome.FileChooser for Choose Folder",
        lambda: next(
            (w for w in windows() if w["app_id"] == "org.aizome.FileChooser" and w.get("focused")),
            None,
        ),
    )
    print("folder chooser:", chooser)
    time.sleep(0.3)
    user("aizomectl input key Return")
    machine.wait_until_succeeds("test -s /tmp/qt-folder.rc", timeout=30)
    rc = machine.succeed("cat /tmp/qt-folder.rc").strip()
    output = machine.succeed("cat /tmp/qt-folder.log")
    chosen = machine.succeed("cat /tmp/qt-folder.out").strip()
    assert rc == "0", f"rc={rc}, output={output}"
    assert chosen == "/home/alice/Music", f"chosen={chosen!r}, output={output}"

with subtest("explicit QT_QPA_PLATFORMTHEME=gtk3 override loads GTK 3 dialog without aborting"):
    spawn_probe(
        "folder",
        "/home/alice/Music",
        "/tmp/qt-gtk3.out",
        "/tmp/qt-gtk3.log",
        "/tmp/qt-gtk3.rc",
        extra_env="QT_QPA_PLATFORMTHEME=gtk3",
    )
    dialog = until(
        "focused GTK 3 folder chooser dialog under gtk3 override",
        lambda: next(
            (w for w in windows() if w["title"] == "Probe Folder" and w.get("focused")),
            None,
        ),
    )
    print("gtk3 override dialog:", dialog)
    assert dialog["app_id"] != "org.aizome.FileChooser", f"gtk3 override still routed to portal: {dialog}"
    maps = machine.succeed(f"cat /proc/{dialog['pid']}/maps")
    assert "libqgtk3.so" in maps, f"libqgtk3.so not loaded in pid {dialog['pid']}"
    assert "libgtk-3.so" in maps, f"libgtk-3.so not loaded in pid {dialog['pid']}"
    time.sleep(0.3)
    user("aizomectl input key Escape")
    machine.wait_until_succeeds("test -s /tmp/qt-gtk3.rc", timeout=30)
    rc = machine.succeed("cat /tmp/qt-gtk3.rc").strip()
    output = machine.succeed("cat /tmp/qt-gtk3.log")
    assert rc == "0", f"rc={rc}, output={output}"
    assert "GLib-GIO-ERROR" not in output, output

with subtest("no process dumped core"):
    rc, coredumps = machine.execute("coredumpctl --no-pager list")
    assert rc != 0, f"unexpected coredumps:\n{coredumps}"
