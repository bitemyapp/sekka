import json
import os
import shlex
import time

# What the greeter and Alice's shell show, as the kit writes it.
GREETER = "/run/greeter-inspect"
DESKTOP = "/run/user/1000/desktop-inspect"
RUNTIME = "XDG_RUNTIME_DIR=/run/user/1000 "


def as_alice(command):
    return f"su -s /bin/sh alice -c {shlex.quote(RUNTIME + command)}"


def until(what, check, timeout=60):
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        try:
            last = check()
        except Exception as e:
            last = e
        if last:
            return last
        time.sleep(0.5)
    raise Exception(f"timed out waiting for {what}: {last!r}")


def show(session, name):
    return machine.succeed(f"loginctl show-session {shlex.quote(session)} -p {name} --value").strip()


def logins():
    """Alice's logins as logind lists them."""
    listed = json.loads(machine.succeed("loginctl list-sessions --json=short"))
    return [s for s in listed if s["user"] == "alice" and s["class"] == "user"]


def login_on(tty):
    found = [s["session"] for s in logins() if s["tty"] == tty]
    return found[0] if len(found) == 1 else None


def display():
    """The login logind takes for Alice's when a program in her user
    manager, in none of them, asks for one."""
    return machine.succeed("loginctl show-user alice -p Display --value").strip()


def outputs():
    status, out = machine.execute(as_alice("aizomectl --json --socket /run/user/1000/aizome.*.sock outputs"))
    try:
        return json.loads(out)["outputs"] if status == 0 else []
    except ValueError:
        return []


def colours(name):
    """How many colours the monitor shows, from QEMU's own picture of it
    (a PPM: the test's QEMU writes no PNG). A text console, or a display
    nothing draws on, has a handful; a desktop has thousands."""
    path = os.path.join(machine.out_dir, name + ".ppm")
    reply = machine.send_monitor_command(f"screendump {path}")
    assert os.path.exists(path), reply
    with open(path, "rb") as f:
        data = f.read()
    os.remove(path)
    # P6, width and height, the maximum, then three bytes a pixel.
    pixels = data.split(b"\n", 3)[3]
    return len({pixels[i : i + 3] for i in range(0, len(pixels), 3 * 7)})


def documents(directory):
    out = machine.succeed(f'for f in {directory}/*.json; do [ -f "$f" ] && cat "$f" && echo; done; true')
    return [json.loads(line) for line in out.splitlines() if line.strip()]


def texts():
    return [
        e["text"]
        for d in documents(GREETER)
        for e in d.get("elements", [])
        if e.get("text") and e.get("visible", True)
    ]


def shows(text):
    return until(f"{text!r} on the login screen", lambda: any(t.lower() == text.lower() for t in texts()))


def password_dialog():
    shells = {int(pid) for pid in machine.succeed("pgrep -u alice -x aizome-shell").split()}
    return any(
        e.get("name") == "auth-password" and e.get("visible")
        for d in documents(DESKTOP)
        if d.get("pid") in shells
        for e in d.get("elements", [])
    )


def manager_environment():
    return set(machine.succeed(as_alice("systemctl --user show-environment")).splitlines())


SSH = "ssh -i /root/alice-key -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null"


def administrator_task():
    """An administrator's task started from the desktop gets the shell's
    password dialog. polkit places the task's process, in her user manager,
    in her display session, and asks that session's agent. With no agent
    there the task fails at once, so it is started until one answers."""

    def asked():
        waiting, _ = machine.execute(as_alice("systemctl --user is-active --quiet administrator-task.service"))
        if waiting != 0:
            machine.execute(
                as_alice(
                    "systemd-run --user --quiet --collect --unit=administrator-task /run/wrappers/bin/pkexec true"
                )
            )
        return password_dialog()

    until("the shell's password dialog", asked, timeout=30)
    machine.execute(as_alice("systemctl --user stop administrator-task.service"))
    until("the password dialog put away", lambda: not password_dialog(), timeout=30)


def another_login_comes_and_goes(login):
    """Alice logs in over SSH once more, and out. logind chooses her display
    session again whenever a login of hers starts or ends, and the
    desktop's, a Wayland session since the compositor took it, now wins.
    polkit places the desktop's programs there from then on, and must still
    find the shell's agent."""
    machine.succeed(f"{SSH} alice@localhost true")
    until("the desktop's login as her display session", lambda: display() == login)
    administrator_task()


def desktop(name, tty):
    """Alice's desktop is on the screen and works, started from her login
    on `tty`."""
    login = until(f"Alice's login on {tty}", lambda: login_on(tty))
    machine.wait_until_succeeds(as_alice("systemctl --user is-active aizome.service"), timeout=120)
    try:
        until("a display in the compositor", outputs)
        machine.wait_until_succeeds("pgrep -u alice -x aizome-shell", timeout=60)
        until("the desktop on the screen", lambda: colours(name) > 256)
        # The compositor holds the login it was started from: its seat
        # library names the kind of session it took control of.
        until(f"session {login} as the compositor's", lambda: show(login, "Type") == "wayland")
        administrator_task()
    finally:
        machine.screenshot(name)
    return login


def sign_out(login):
    """Sign Out as Yukimi does it, from a program in her user manager: it
    has logind end the login the launcher named and, told none, her display
    session. The desktop's login ends, and no other."""
    command = 'exec loginctl terminate-session "${XDG_SESSION_ID:-auto}"'
    machine.succeed(as_alice(f"systemd-run --user --quiet --wait --pipe --collect sh -c {shlex.quote(command)}"))
    machine.wait_until_fails("pgrep -u alice -x aizome", timeout=60)
    machine.wait_until_fails(f"loginctl show-session {shlex.quote(login)}", timeout=60)
    assert over_ssh in [s["session"] for s in logins()], (over_ssh, logins())
    machine.wait_until_succeeds(
        as_alice("systemctl --user show -p ActiveState --value aizome-session-watch.service | grep -qx inactive"),
        timeout=60,
    )
    # The session took its variables back out of her manager, which the
    # login over SSH keeps running.
    after = manager_environment()
    assert after == baseline, {"left": sorted(after - baseline), "lost": sorted(baseline - after)}


failed = {}
# Alice's login over SSH, and her manager's environment before any desktop:
# each one must leave it as it found it.
over_ssh = ""
baseline: set[str] = set()


def attempt(name, run):
    """Try one way of starting the desktop. A failure is recorded with
    what logind and the compositor say, and the machine is left without a
    desktop for the next way to start from."""
    with subtest(name):
        try:
            run()
            print(f"{name}: the desktop came up")
            return
        except Exception as e:
            failed[name] = str(e)
            print(f"{name}: FAILED: {e}")
            print(machine.succeed("loginctl list-sessions --no-pager; loginctl show-user alice --no-pager"))
            print(
                machine.succeed(
                    "journalctl -b --no-pager -o cat _SYSTEMD_USER_UNIT=aizome.service "
                    "| grep -v -e '^$' -e icu_provider -e xwayland | tail -n 40"
                )
            )
        machine.succeed("systemctl stop greetd")
        for s in logins():
            if s["seat"]:
                machine.execute(f"loginctl terminate-session {shlex.quote(s['session'])}")
        machine.wait_until_fails("pgrep -u alice -x aizome", timeout=60)
        machine.wait_until_succeeds(
            as_alice("systemctl --user show -p ActiveState --value aizome.service | grep -Eqx 'inactive|failed'"),
            timeout=60,
        )


machine.start()
machine.wait_for_unit("multi-user.target")
machine.wait_for_unit("sshd.service")

with subtest("Alice logs in over SSH first: a login without a seat, and her display session"):
    machine.succeed(
        "ssh-keygen -q -t ed25519 -N '' -f /root/alice-key",
        "install -d -m 700 -o alice -g users /home/alice/.ssh",
        "install -m 600 -o alice -g users /root/alice-key.pub /home/alice/.ssh/authorized_keys",
        f"systemd-run --unit=alice-over-ssh {SSH} -tt alice@localhost sleep infinity",
    )
    over_ssh = until("Alice's login over SSH", lambda: [s["session"] for s in logins()])[0]
    assert show(over_ssh, "Seat") == "", show(over_ssh, "Seat")
    assert show(over_ssh, "Type") == "tty", show(over_ssh, "Type")
    until("it as her display session", lambda: display() == over_ssh)
    machine.wait_for_unit("user@1000.service")
    baseline = manager_environment()


def by_itself():
    # greetd's first start since boot logs Alice in by itself: a session
    # logind registers as a text login, like the one over SSH, so that one
    # stays her display session.
    machine.succeed("systemctl start --no-block greetd")
    login = desktop("1-logged-in-by-itself", "tty1")
    assert display() == over_ssh, (display(), over_ssh)
    another_login_comes_and_goes(login)
    sign_out(login)
    machine.succeed("systemctl stop greetd")


def at_the_login_screen():
    # Started again, greetd shows the login screen. It asks logind for a
    # Wayland session, which logind prefers to a text login as her display
    # session whichever came first.
    machine.succeed(f"rm -f {GREETER}/*.json", "systemctl start --no-block greetd")
    machine.wait_until_succeeds("pgrep -u greeter -x aizome-greeter", timeout=120)
    shows("Alice Kimura")
    time.sleep(1)
    # Remembered from her last login, she is already picked.
    if "Session: Aizome" not in texts():
        machine.send_key("ret")
    shows("Session: Aizome")
    machine.send_chars("alices-password\n")
    login = desktop("2-at-the-login-screen", "tty1")
    assert display() == login, (display(), login)
    sign_out(login)
    machine.succeed("systemctl stop greetd")


def from_a_text_console():
    # No login screen: a text login on the second console, and the
    # launcher typed there.
    machine.succeed("chvt 2")
    machine.wait_until_tty_matches("2", "login: ")
    machine.send_chars("alice\n")
    machine.wait_until_tty_matches("2", "Password: ")
    machine.send_chars("alices-password\n")
    until("Alice's login on tty2", lambda: login_on("tty2"))
    machine.wait_until_succeeds("pgrep -t tty2 -u alice", timeout=60)
    time.sleep(1)
    machine.send_chars("aizome-session\n")
    login = desktop("3-from-a-text-console", "tty2")
    assert display() == over_ssh, (display(), over_ssh)
    sign_out(login)


attempt("logging in by itself, after the login over SSH", by_itself)
attempt("at the login screen, after the login over SSH", at_the_login_screen)
attempt("from a text console, after the login over SSH", from_a_text_console)

assert not failed, failed
