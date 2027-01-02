# SPDX-License-Identifier: GPL-3.0-or-later
# Terminals open in bash set up as Sekka's fish was (sekka.bash), where
# calamares.terminalShell is "bash" (../terminal-shell.nix): the default with
# Aizome, with Omarchy's readline settings (inputrc). Only people's own
# terminal shells load it: not root, bash -c or scripts, a dumb terminal, or
# a shell nested in another (nix develop, tmux), which stay as NixOS sets
# bash up. Hotaru's own shells load it even when Hotaru was started from a
# shell.
{
  config,
  lib,
  pkgs,
  applicationPkgs ? pkgs,
  ...
}:
let
  # The commands sekka.bash sets up call these.
  tools = with applicationPkgs; [
    eza
    mise
    zoxide
    starship
    fzf
    bat
  ];
  # Omarchy's Starship prompt, with its license.
  omarchyPrompt = lib.fileset.toSource {
    root = ../starship;
    fileset = lib.fileset.unions [
      ../starship/starship.toml
      ../starship/LICENSE
    ];
  };
  starshipConfig = "${omarchyPrompt}/starship.toml";
  promptInit =
    pkgs.runCommand "sekka-bash-prompt-init"
      {
        nativeBuildInputs = [
          applicationPkgs.starship
          applicationPkgs.zoxide
        ];
        starship = lib.getExe applicationPkgs.starship;
        inherit starshipConfig;
      }
      ''
        source ${./prompt-init.bash}
      '';
  init = pkgs.replaceVars ./sekka.bash {
    inputrc = ./inputrc;
    mise = lib.getExe applicationPkgs.mise;
    fzfKeyBindings = "${applicationPkgs.fzf}/share/fzf/key-bindings.bash";
    inherit starshipConfig promptInit;
  };
in
{
  config = lib.mkIf (config.calamares.terminalShell == "bash") {
    environment.systemPackages = tools;
    # After NixOS's own setup, so its ls alias gives way to eza's.
    #
    # Decided on purpose, not overlooked (the project's owner, 2027-01-01):
    # a shell nested in another (SHLVL above 1, unless Hotaru started it)
    # stays as NixOS sets bash up, as such shells stayed out of fish. A
    # change is not a fix: raise it with the owner. DEVELOPERS.md ("The
    # terminal shell", "Decided on purpose") says what it costs, and
    # checks.bash fails without it.
    programs.bash.interactiveShellInit = lib.mkAfter ''
      if [[ $EUID -ne 0 && -z ''${BASH_EXECUTION_STRING-} && ''${TERM-} != dumb && ( ''${SHLVL-} == 1 || $PPID == "''${HOTARU_SHELL_PARENT-}" ) ]]; then
        source ${init}
      fi
    '';
  };
}
