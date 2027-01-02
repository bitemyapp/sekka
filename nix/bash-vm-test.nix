# Sekka's bash in a disposable VM (calamares.terminalShell = "bash", the
# default with Aizome): a person's TTY login loads it, with Omarchy's
# settings and commands, fzf searches, zoxide, mise and Starship prompt, and
# readline's keys on the Linux console; in a terminal, Flyline edits the
# command line. Root, bash -ic and nested shells stay as NixOS sets bash up;
# a shell Hotaru starts loads it even at a deeper SHLVL. checks.terminal-shell
# evaluates where it is the default; checks.genkan-keyboard opens it in Hotaru
# and foot.
{
  pkgs,
  applicationsModule,
  applicationPkgs,
}:
let
  # Typed into the autologin's bash, so it reports on that interactive shell.
  check = pkgs.writeText "bash-check.bash" ''
    {
      shopt -q login_shell && echo login
      [[ $(type -t flyline) == builtin ]] || echo flyline=off
      echo bat=$BAT_THEME
      [[ $(alias ls) == *'eza -lh --group-directories-first --icons=auto'* ]] && echo ls=eza
      [[ $(alias cd) == *zd* ]] && echo cd=zd
      declare -F __zoxide_z >/dev/null && echo zoxide
      declare -F _mise_hook >/dev/null && echo mise
      [[ $PROMPT_COMMAND == *starship_precmd* ]] && echo prompt=starship
      # Omarchy's error symbol; Starship's own is a red ❯.
      [[ $(starship prompt --status=1) == *✗* ]] && echo prompt=omarchy
      # Timed from $EPOCHREALTIME, with a fixed continuation prompt.
      [[ $PS0 == *EPOCHREALTIME* && $(declare -f starship_preexec) != *'starship time'* ]] && echo timer=bash
      [[ $PS2 == *∙* ]] && echo ps2=starship
      bind -X | grep -q '"\\C-r" "__fzf_history__"' && echo history=fzf
      bind -X | grep -q '"\\e\\C-f" "fzf-file-widget"' && echo files=fzf
      bind -X | grep -q '"\\e\\C-l" "_sekka_fzf_git_log"' && echo git-log=fzf
      bind -X | grep -q '"\\e\\C-s" "_sekka_fzf_git_status"' && echo git-status=fzf
      ls / | grep -q Permissions && echo listing=eza
    } >/tmp/bash-state 2>&1
  '';
  terminalCheck = pkgs.writeText "terminal-check.bash" ''
    {
      type -t flyline
      flyline settings
      echo "prompt=$PROMPT_COMMAND"
      # A running command's name titles the window, past history's ninth
      # entry too.
      for n in {1..12}; do history -s "true $n"; done
      history -s "sleep 5"
      _sekka_set_title
      [[ $REPLY == $'\e]2;sleep\a' ]] && echo title=command || echo "title=''${REPLY@Q}"
    } > /tmp/terminal-state 2>&1
  '';
  # Typed into a bash in a pseudo-terminal, as a terminal's shell. Plain
  # words only: Flyline closes brackets and quotes as they are typed.
  terminalInput = pkgs.writeText "terminal-input" ''
    source ${terminalCheck}; exit
  '';
  terminal = pkgs.writeShellScript "terminal" ''
    exec ${pkgs.util-linux}/bin/script -qec 'stty cols 100 rows 40; exec env -u SHLVL TERM=xterm-256color bash -i' /dev/null < ${terminalInput}
  '';
  # Started as Hotaru starts it: nested, but with Hotaru's PID as its
  # parent's.
  hotaru = pkgs.writeShellScript "hotaru-like" ''
    exec ${pkgs.util-linux}/bin/script -qec 'stty cols 100 rows 40; exec env SHLVL=3 HOTARU_SHELL_PARENT=$PPID TERM=xterm-256color bash -i' /dev/null < ${terminalInput}
  '';
  rootInput = pkgs.writeText "root-input" ''
    { type -t flyline; alias ls; echo "prompt=$PROMPT_COMMAND"; } > /tmp/root-shell 2>&1; exit
  '';
in
pkgs.testers.runNixOSTest {
  name = "sekka-bash";
  nodes.machine = {
    imports = [ applicationsModule ];
    # What the installed flake passes; no applications are chosen here.
    _module.args = {
      inherit applicationPkgs;
      aiPackages = { };
      ompPackage = null;
    };
    calamares.applications = [ ];
    calamares.terminalShell = "bash";
    calamares.installUser = "alice";
    users.users.alice.isNormalUser = true;
    services.getty.autologinUser = "alice";
  };
  testScript = ''
    import re

    machine.wait_for_unit("multi-user.target")

    # The TTY login stays in bash and loads Sekka's setup, without Flyline on
    # the Linux console.
    machine.wait_until_succeeds("pgrep -u alice -x bash", timeout=60)
    machine.wait_until_tty_matches("1", "~")
    machine.send_chars("source ${check}\n")
    machine.wait_for_file("/tmp/bash-state", timeout=30)
    machine.sleep(1)
    state = machine.succeed("cat /tmp/bash-state").splitlines()
    expected = [
        "login",
        "flyline=off",
        "bat=ansi",
        "ls=eza",
        "cd=zd",
        "zoxide",
        "mise",
        "prompt=starship",
        "prompt=omarchy",
        "timer=bash",
        "ps2=starship",
        "history=fzf",
        "files=fzf",
        "git-log=fzf",
        "git-status=fzf",
        "listing=eza",
    ]
    assert state == expected, state
    machine.screenshot("bash")

    # cd falls back to zoxide for a directory it has been to. zoxide records
    # a directory at the next prompt, in the background.
    machine.send_chars("cd /etc/systemd\n")
    machine.send_chars("cd /\n")
    machine.wait_until_succeeds("runuser -l alice -c 'zoxide query --list' | grep -x /etc/systemd", timeout=30)
    machine.send_chars("cd systemd; pwd > /tmp/zoxide\n")
    machine.wait_for_file("/tmp/zoxide", timeout=30)
    machine.sleep(1)
    assert machine.succeed("cat /tmp/zoxide").strip() == "/etc/systemd"

    # A nested bash stays as NixOS sets it up.
    machine.send_chars("bash\n")
    machine.send_chars("alias ls > /tmp/nested; exit\n")
    machine.wait_for_file("/tmp/nested", timeout=30)
    machine.sleep(1)
    nested = machine.succeed("cat /tmp/nested")
    assert "--color=tty" in nested, nested

    # In a terminal, Flyline edits the command line, set up towards fish.
    machine.succeed("runuser -l alice -c ${terminal}")
    # Flyline colours its settings even into a file.
    state = re.sub(r"\x1b\[[0-9;]*m", "", machine.succeed("cat /tmp/terminal-state"))
    assert state.startswith("builtin\n"), state
    for setting, value in [
        ("show_animations", "false"),
        ("auto_suggest", "false"),
        ("cursor.backend", "Terminal"),
        ("enable_easter_eggs", "false"),
    ]:
        assert f"\n{setting}\n  Current: {value}\n" in state, (setting, state)
    assert "runBashCommand('_sekka_fzf_git_log')" in state, state
    assert "starship_precmd" in state, state
    assert "\ntitle=command\n" in state, state

    # So in one Hotaru starts, even from another shell.
    machine.succeed("rm /tmp/terminal-state")
    machine.succeed("runuser -l alice -c ${hotaru}")
    state = machine.succeed("cat /tmp/terminal-state")
    assert state.startswith("builtin\n") and "starship_precmd" in state, state

    # bash -ic, as scripts and programs start it, stays as NixOS sets it up.
    shell = machine.succeed("runuser -l alice -c \"env -u SHLVL bash -ic 'type -t flyline; alias ls'\" 2>&1")
    assert "builtin" not in shell and "--color=tty" in shell, shell

    # So does root's interactive bash.
    machine.succeed("${pkgs.util-linux}/bin/script -qec 'stty cols 100 rows 40; env -u SHLVL bash -i' /dev/null < ${rootInput}")
    root = machine.succeed("cat /tmp/root-shell")
    assert "builtin" not in root and "--color=tty" in root and "starship" not in root, root
  '';
}
