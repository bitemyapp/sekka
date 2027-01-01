{ pkgs, aizomeSource }:
let
  bash = "${pkgs.bash}/bin/bash";
  sleep = "${pkgs.coreutils}/bin/sleep";
  # ananicy names a process after the basename of its argv[0], read when it
  # sees the exec. Each stand-in below is a forked bash that execs itself
  # under a real program's name, so ananicy sees a single exec under it.
  # A process waits until ananicy has set its own nice value before it starts
  # the next, so that one inherits it as a real child would.
  waitNice = value: ''
    until [ "$(${pkgs.coreutils}/bin/cut -d ' ' -f 19 /proc/$$/stat)" = ${value} ]; do
      ${sleep} 0.2
    done
  '';
  compiler = pkgs.writeText "compiler" "while :; do ${sleep} 1; done";
  shell = pkgs.writeText "shell" ''
    ${waitNice "0"}
    ( exec -a rustc ${bash} ${compiler} ) &
    wait
  '';
  # CachyOS's rules give foot nice -4 ("Doc-View").
  terminal = pkgs.writeText "terminal" ''
    ${waitNice "-4"}
    ( exec ${bash} ${shell} ) &
    wait
  '';
  # Terminals started every 5 ms from just before ananicy starts until it has
  # classified the first, so that some start during each step of its startup.
  # Each blocks reading a pipe that nothing writes to.
  startupTerminals = pkgs.writeText "startup-terminals" ''
    PATH=${pkgs.coreutils}/bin:/run/current-system/sw/bin
    exec 3< <(sleep infinity)
    systemctl start --no-block ananicy-cpp
    first=
    for _ in $(seq 500); do
      ( exec -a foot ${bash} -c 'read -u 3' ) &
      echo $! >> /tmp/startup-terminals
      first=''${first:-$!}
      [ "$(cut -d ' ' -f 19 /proc/$first/stat)" = -4 ] && break
      sleep 0.005
    done
    touch /tmp/startup-terminals.done
    wait
  '';
  nvme = pkgs.runCommand "nvme.img" { } "${pkgs.coreutils}/bin/truncate -s 64M $out";
  probe = pkgs.runCommand "scheduling-probe" { nativeBuildInputs = [ pkgs.stdenv.cc ]; } ''
    mkdir -p $out/bin
    cc -Wall -Wextra -Werror -pthread ${../tests/scheduling-probe.c} -o $out/bin/probe
    for name in chrome nix codex node antigravity-app language_server; do cp $out/bin/probe $out/bin/$name; done
  '';
  background = import ./scheduling/background.nix { inherit pkgs; };
  launch = import ./scheduling/aizome-launch-probe.nix {
    inherit pkgs;
    source = aizomeSource;
  };
  launchChild = pkgs.writeShellScript "aizome-launch-child" ''
    set -eu
    test "$PWD" = /tmp
    test "$AIZOME_LAUNCH_TEST" = preserved
    test "$1" = 'literal $value'
    exec ${probe}/bin/probe
  '';
  argvProbe = pkgs.writeShellScript "scheduling-argv" ''
    set -eu
    test "$PWD" = /tmp
    test "$SCHED_MARKER" = preserved
    test "$1" = 'literal $value'
    exit 37
  '';
  nestedJob = pkgs.writeShellScript "nested-harness" ''
    # Keep this PID in the background until the driver has seen it there.
    # On a busy builder the driver can miss the entire sleep before exec.
    until [ -e /run/start-nested-harness ]; do ${sleep} 0.2; done
    exec ${probe}/bin/codex jobs ${probe}/bin/probe
  '';
  # Antigravity's app starts its agent under a generic name.
  antigravityAgent = pkgs.writeShellScript "antigravity-agent" ''
    exec ${probe}/bin/language_server jobs ${probe}/bin/probe --override_ide_name antigravity
  '';
in
pkgs.testers.runNixOSTest {
  name = "sekka-tuning";
  nodes.machine =
    { lib, ... }:
    {
      imports = [ ../installer/genkan/rust/system/tuning.nix ];
      calamares.tuning.enable = true;
      # The kernel installed systems use.
      boot.kernelPackages = pkgs.linuxPackages_latest;
      # The test driver reads the kernel log; tuning lowers it to 3.
      boot.consoleLogLevel = lib.mkForce 7;
      virtualisation.memorySize = 1024;
      users.users.demo = {
        isNormalUser = true;
        uid = 1000;
        linger = true;
      };
      environment.systemPackages = [ pkgs.python3 ];
      virtualisation.qemu.options = [
        "-drive file=${nvme},if=none,id=nvme,format=raw,snapshot=on"
        "-device nvme,serial=sekka,drive=nvme"
      ];
    };
  globalTimeout = 1200;
  testScript = builtins.readFile ../tests/vm_start.py + ''
    import shlex

    start_vm(machine)

    # How long a rule, scheduler or process may take to show. These check
    # that tuning applies, not how fast: on a loaded CI host the VM can be
    # starved for more than 30 seconds.
    WAIT = 120

    machine.wait_for_unit("ananicy-cpp.service")

    # Ubuntu's lowlatency-kernel boot options take effect.
    cmdline = machine.succeed("cat /proc/cmdline")
    assert "preempt=full" in cmdline and "rcu_nocbs=all" in cmdline, cmdline
    assert "(full)" in machine.succeed("cat /sys/kernel/debug/sched/preempt")
    machine.succeed("journalctl -k | grep 'Offload RCU callbacks from CPUs'")

    # mq-deadline for NVMe, BFQ for rotating disks (QEMU's virtio disk).
    machine.wait_until_succeeds("grep -F '[mq-deadline]' /sys/block/nvme0n1/queue/scheduler", timeout=WAIT)
    assert machine.succeed("cat /sys/block/vda/queue/rotational").strip() == "1"
    machine.wait_until_succeeds("grep -F '[bfq]' /sys/block/vda/queue/scheduler", timeout=WAIT)

    # ps shows "-" for the nice value of a SCHED_IDLE process; stat has it.
    def wait_nice(pid, value):
        machine.wait_until_succeeds(f"[ \"$(cut -d ' ' -f 19 /proc/{pid}/stat)\" = {value} ]", timeout=WAIT)

    def started(pattern, parent=None):
        query = f"pgrep -f '{pattern}'" if parent is None else f"pgrep -P {parent} -f '{pattern}'"
        machine.wait_until_succeeds(query, timeout=WAIT)
        return machine.succeed(query).strip()

    # A terminal keeps -4, the shell in it runs at 0 and a compiler at 3.
    machine.succeed("systemd-run --unit=terminal ${bash} -c '( exec -a foot ${bash} ${terminal} ) & wait'")
    terminal = started("^foot ")
    wait_nice(terminal, -4)
    shell = started("${shell}", terminal)
    wait_nice(shell, 0)
    compiler = started("^rustc ", shell)
    wait_nice(compiler, 3)
    assert "SCHED_OTHER" in machine.succeed(f"chrt -p {compiler}")

    # A compiler in a Nix build inherits SCHED_IDLE and the idle I/O class from
    # nix-daemon. The rule changes only its nice value, which SCHED_IDLE ignores.
    machine.succeed(
        "systemd-run --unit=build ${pkgs.util-linux}/bin/chrt --idle 0 "
        + "${pkgs.util-linux}/bin/ionice -c 3 ${pkgs.coreutils}/bin/nice -n 16 "
        + "${bash} -c '( exec -a rustc ${bash} ${compiler} ) & wait'"
    )
    build = started("^rustc ", machine.succeed("systemctl show -P MainPID build").strip())
    wait_nice(build, 3)
    assert "SCHED_IDLE" in machine.succeed(f"chrt -p {build}")
    assert machine.succeed(f"ionice -p {build}").strip() == "idle"

    with subtest("a terminal started while ananicy starts is classified"):
        # ananicy scans /proc once at startup. A process started after the
        # scan but before ananicy receives exec events used to keep its
        # inherited priority, as the terminal above once did on a loaded CI host.
        machine.succeed("systemctl stop ananicy-cpp")
        machine.succeed("systemd-run --unit=startup-terminals ${bash} ${startupTerminals}")
        machine.wait_for_file("/tmp/startup-terminals.done", timeout=WAIT)
        machine.wait_until_succeeds(
            "for pid in $(cat /tmp/startup-terminals); do "
            + "[ \"$(cut -d ' ' -f 19 /proc/$pid/stat)\" = -4 ] || exit 1; done",
            timeout=WAIT,
        )
        machine.succeed("systemctl stop startup-terminals")

    def user(command):
        return "runuser -u demo -- env XDG_RUNTIME_DIR=/run/user/1000 " + \
            "DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus sh -c " + shlex.quote(command)

    def all_threads(pid, policy=None, nice=None, io=None):
        code = f"""
    import os, pathlib, subprocess
    tasks = list(pathlib.Path('/proc/{pid}/task').iterdir())
    assert len(tasks) >= 5, tasks
    for task in tasks:
        tid = int(task.name)
        if {policy!r} is not None:
            assert os.sched_getscheduler(tid) == {policy!r}, (tid, os.sched_getscheduler(tid))
        if {nice!r} is not None:
            assert os.getpriority(os.PRIO_PROCESS, tid) == {nice!r}, (tid, os.getpriority(os.PRIO_PROCESS, tid))
        if {io!r} is not None:
            assert subprocess.check_output(['ionice', '-p', str(tid)], text=True).strip() == {io!r}
    """
        machine.wait_until_succeeds("python3 -c " + shlex.quote(code), timeout=WAIT)

    with subtest("existing Nix workers all receive idle CPU and I/O policy"):
        machine.succeed("systemctl stop ananicy-cpp")
        machine.succeed("systemd-run --unit=nix-probe ${probe}/bin/nix")
        nix = machine.succeed("systemctl show -P MainPID nix-probe").strip()
        all_threads(nix, policy=0)
        machine.succeed("systemd-run --unit=chrome-probe ${probe}/bin/chrome retitle")
        chrome = machine.succeed("systemctl show -P MainPID chrome-probe").strip()
        all_threads(chrome, nice=0)
        # Negative control: the original daemon changes the main thread,
        # while workers created before it started retain normal policy.
        machine.succeed("systemd-run --unit=unpatched-ananicy ${pkgs.ananicy-cpp}/bin/ananicy-cpp start")
        machine.wait_until_succeeds(f"chrt -p {nix} | grep SCHED_IDLE")
        control = f"import os,pathlib; p='{nix}'; assert any(os.sched_getscheduler(int(t.name)) == 0 for t in pathlib.Path('/proc/'+p+'/task').iterdir())"
        machine.succeed("python3 -c " + shlex.quote(control))
        machine.succeed("systemctl stop unpatched-ananicy")
        machine.succeed("systemctl start ananicy-cpp")
        all_threads(nix, policy=5, io="idle")
        all_threads(chrome, nice=-4)

    with subtest("late Nix threads are classified too"):
        machine.succeed(f"kill -USR2 {nix}")
        machine.wait_until_succeeds(f"test $(ls /proc/{nix}/task | wc -l) -eq 6")
        all_threads(nix, policy=5, io="idle")

    with subtest("a retitled Chrome child is classified without exec"):
        machine.succeed(f"kill -USR1 {chrome}")
        child = started(".", chrome)
        wait_nice(child, -4)

    with subtest("a shell wrapper's second exec gets its browser rule"):
        machine.succeed("systemd-run --unit=chrome-wrapper ${bash} -c 'exec ${probe}/bin/chrome'")
        wrapped = machine.succeed("systemctl show -P MainPID chrome-wrapper").strip()
        all_threads(wrapped, nice=-4)

    with subtest("Proton games receive their game rule at startup and on exec"):
        def launch_game(unit, windows_path):
            # Steam's launcher runs at nice 16 with idle I/O. Proton exposes
            # the game's Windows path in argv[0] and a different Linux exe.
            machine.succeed(
                f"systemd-run --unit={unit} -p Nice=16 -p IOSchedulingClass=idle "
                + "${pkgs.coreutils}/bin/env --argv0=" + shlex.quote(windows_path) + " ${probe}/bin/probe"
            )
            return machine.succeed(f"systemctl show -P MainPID {unit}").strip()

        machine.succeed("systemctl stop ananicy-cpp")
        wow = launch_game("wow-retail", r"C:\Program Files (x86)\World of Warcraft\_retail_\Wow.exe")
        all_threads(wow, policy=0, nice=16, io="idle")
        machine.succeed("systemctl start ananicy-cpp")
        all_threads(wow, policy=0, nice=-5, io="best-effort: prio 0")
        classic = launch_game("wow-classic", r"C:\Games\World of Warcraft\_classic_\WowClassic.exe")
        all_threads(classic, policy=0, nice=-5, io="best-effort: prio 0")

    with subtest("interpreted harnesses override the generic Node idle rule"):
        machine.succeed("systemd-run --unit=node-harness ${probe}/bin/node /tmp/node_modules/@google/gemini-cli/cli.js")
        node = machine.succeed("systemctl show -P MainPID node-harness").strip()
        all_threads(node, policy=0, nice=-4)

    with subtest("harnesses stay interactive while their jobs enter a low-weight slice"):
        machine.wait_for_unit("user@1000.service")
        machine.succeed(user("systemd-run --user --unit=agent-parent --slice=app.slice ${probe}/bin/codex jobs ${probe}/bin/probe"))
        agent_pid = started("${probe}/bin/codex")
        wait_nice(agent_pid, -4)
        group = machine.succeed(f"cat /proc/{agent_pid}/cgroup").strip()
        assert "/app.slice/agent-parent.service" in group, group
        assert machine.succeed(user("systemctl --user show -P CPUWeight app-background.slice")).strip() == "20"
        machine.succeed(f"kill -USR1 {agent_pid}")
        child = started(".", agent_pid)
        machine.wait_until_succeeds(f"grep -q '/app.slice/app-background.slice/app-sekka-work-' /proc/{child}/cgroup")
        assert machine.succeed(f"cat /proc/{agent_pid}/cgroup").strip() == group
        wait_nice(agent_pid, -4)
        # Even a shell reset to nice 0 cannot escape its ancestor's CPU weight.
        command = "${background}/bin/sekka-background ${background}/bin/sekka-background " + \
            "${argvProbe} 'literal $value'"
        status, output = machine.execute(user("cd /tmp; export SCHED_MARKER=preserved; " + command))
        assert status == 37, (status, output)
        # The job scope follows explicit stops of the original launcher.
        machine.succeed(user("systemctl --user stop agent-parent"))
        machine.wait_until_fails(f"kill -0 {child}")

    with subtest("a nested harness regains interactive priority from a background job"):
        machine.succeed(user("systemd-run --user --unit=nested-parent --slice=app.slice ${probe}/bin/codex jobs ${nestedJob}"))
        parent = machine.succeed(user("systemctl --user show -P MainPID nested-parent")).strip()
        machine.succeed(f"kill -USR1 {parent}")
        nested = started(".", parent)
        machine.wait_until_succeeds(f"grep -Fq '/app-background.slice/' /proc/{nested}/cgroup", timeout=WAIT)
        machine.succeed("touch /run/start-nested-harness")
        machine.wait_until_succeeds(f"grep -Fq '/app.slice/app-sekka-agent-' /proc/{nested}/cgroup", timeout=WAIT)
        wait_nice(nested, -4)
        machine.succeed(f"kill -USR1 {nested}")
        child = started(".", nested)
        machine.wait_until_succeeds(f"grep -Fq '/app-background.slice/' /proc/{child}/cgroup", timeout=WAIT)

    with subtest("Antigravity's agent has its commands moved, not its app"):
        machine.succeed(user("systemd-run --user --unit=antigravity --slice=app.slice ${probe}/bin/antigravity-app jobs ${antigravityAgent}"))
        app = machine.succeed(user("systemctl --user show -P MainPID antigravity")).strip()
        group = machine.succeed(f"cat /proc/{app}/cgroup").strip()
        assert "/app.slice/antigravity.service" in group, group
        machine.succeed(f"kill -USR1 {app}")
        agent = started("bin/language_server", app)
        machine.succeed(f"kill -USR1 {agent}")
        command = started(".", agent)
        machine.wait_until_succeeds(f"grep -q '/app.slice/app-background.slice/app-sekka-work-' /proc/{command}/cgroup", timeout=WAIT)
        for pid in (app, agent):
            assert machine.succeed(f"cat /proc/{pid}/cgroup").strip() == group

    with subtest("Nix daemon policy is established before workers start"):
        assert machine.succeed("systemctl show -P CPUSchedulingPolicy nix-daemon").strip() == "5"
        assert machine.succeed("systemctl show -P CPUWeight nix-daemon").strip() == "20"

    with subtest("Aizome keybinding and IPC launches leave the compositor service"):
        machine.succeed(user("systemd-run --user --unit=compositor-probe --slice=session.slice " +
            "-p CPUWeight=1000 ${launch}/bin/aizome-launch-probe ${launchChild} 'literal $value'"))
        machine.wait_until_succeeds("test -s /tmp/aizome-launched-pid")
        pid = machine.succeed("cat /tmp/aizome-launched-pid").strip()
        machine.wait_until_succeeds(f"grep -q '/app.slice/' /proc/{pid}/cgroup")
        machine.wait_until_succeeds(f"test $(readlink /proc/{pid}/exe) = ${probe}/bin/probe")
        group = machine.succeed(f"cat /proc/{pid}/cgroup")
        assert "/session.slice/" not in group, group
        scope = group.strip().split("/")[-1]
        assert scope.endswith(".scope"), group
        assert machine.succeed(user(f"systemctl --user show -P CPUWeight {scope}")).strip() in ("100", "[not set]")
  '';
}
