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

with subtest("session exports QT_QPA_PLATFORMTHEME=xdgdesktopportal"):
    shell_env = machine.succeed(
        "tr '\\0' '\\n' < /proc/$(pgrep -u alice -x aizome-shell)/environ"
    )
    assert "QT_QPA_PLATFORMTHEME=xdgdesktopportal" in shell_env, shell_env

machine.succeed("install -d -o alice -g users /home/alice/Docs /home/alice/Music")
machine.succeed("install -o alice -g users /dev/null /home/alice/Docs/note.txt")

with subtest("Qt 6 Open File uses Hako's portal chooser and returns the selected file"):
    spawn_probe(
        "open",
        "/home/alice/Docs",
        "/tmp/qt-open.out",
        "/tmp/qt-open.log",
        "/tmp/qt-open.rc",
    )
    chooser = until(
        "org.aizome.FileChooser for Open File",
        lambda: next((w for w in windows() if w["app_id"] == "org.aizome.FileChooser"), None),
    )
    print("open chooser:", chooser)
    time.sleep(0.5)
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
        "org.aizome.FileChooser for Choose Folder",
        lambda: next((w for w in windows() if w["app_id"] == "org.aizome.FileChooser"), None),
    )
    print("folder chooser:", chooser)
    time.sleep(0.5)
    user("aizomectl input key Return")
    machine.wait_until_succeeds("test -s /tmp/qt-folder.rc", timeout=30)
    rc = machine.succeed("cat /tmp/qt-folder.rc").strip()
    output = machine.succeed("cat /tmp/qt-folder.log")
    chosen = machine.succeed("cat /tmp/qt-folder.out").strip()
    assert rc == "0", f"rc={rc}, output={output}"
    assert chosen == "/home/alice/Music", f"chosen={chosen!r}, output={output}"

with subtest("explicit QT_QPA_PLATFORMTHEME=gtk3 override does not abort on missing GSettings"):
    spawn_probe(
        "folder",
        "/home/alice/Music",
        "/tmp/qt-gtk3.out",
        "/tmp/qt-gtk3.log",
        "/tmp/qt-gtk3.rc",
        extra_env="QT_QPA_PLATFORMTHEME=gtk3",
    )
    dialog = until(
        "GTK 3 folder chooser dialog under gtk3 override",
        lambda: next(
            (w for w in windows() if w["title"] == "Probe Folder"),
            None,
        ),
    )
    print("gtk3 override dialog:", dialog)
    time.sleep(0.3)
    user("aizomectl input key Escape")
    machine.wait_until_succeeds("test -s /tmp/qt-gtk3.rc", timeout=30)
    rc = machine.succeed("cat /tmp/qt-gtk3.rc").strip()
    output = machine.succeed("cat /tmp/qt-gtk3.log")
    assert rc == "0", f"rc={rc}, output={output}"
    assert "GLib-GIO-ERROR" not in output, output
