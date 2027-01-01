# SPDX-License-Identifier: GPL-3.0-or-later
# Terminals open in fish, set up as Omarchy sets it up (its opt-in
# omarchy-fish, package.nix here) with the tools that configuration calls:
# calamares.terminalShell = "fish" (../terminal-shell.nix), which Yukimi
# offers, and which systems keep that turned calamares.fish.enable on or chose
# fish among the installer's applications when it was one.
{
  config,
  lib,
  pkgs,
  applicationPkgs ? pkgs,
  ...
}:
let
  # The omarchy-fish PKGBUILD's dependencies, which its functions call.
  tools = with applicationPkgs; [
    eza
    mise
    zoxide
    starship
    fzf
    fd
    bat
  ];
  omarchyFish = pkgs.callPackage ./package.nix { };
  # Omarchy's Starship prompt, with its license.
  omarchyPrompt = lib.fileset.toSource {
    root = ../starship;
    fileset = lib.fileset.unions [
      ../starship/starship.toml
      ../starship/LICENSE
    ];
  };
in
{
  options.calamares.fish.enable = lib.mkOption {
    type = lib.types.nullOr lib.types.bool;
    default = if builtins.elem "fish" (config.calamares.applications or [ ]) then true else null;
    defaultText = lib.literalExpression ''
      if builtins.elem "fish" config.calamares.applications then true else null
    '';
    description = ''
      Kept for systems that set it, before calamares.terminalShell: `true`
      opens terminals in fish (`"fish"`), `false` in plain bash (`"plain"`).
      `null` leaves it to calamares.terminalShell's default. True where
      "fish" was chosen among the installer's applications.
    '';
  };
  config = lib.mkIf (config.calamares.terminalShell == "fish") {
    environment.systemPackages = [ omarchyFish ] ++ tools;
    programs.fish = {
      enable = true;
      package = applicationPkgs.fish;
      # Omarchy has no ls, ll or l aliases. NixOS's would hide its ls (eza)
      # and fish's own ll.
      shellAliases = lib.genAttrs [ "ls" "ll" "l" ] (_: lib.mkOverride 999 null);
      # Omarchy's prompt, unless you have your own.
      interactiveShellInit = ''
        if not set -q STARSHIP_CONFIG; and not test -e ~/.config/starship.toml
          set -gx STARSHIP_CONFIG ${omarchyPrompt}/starship.toml
        end
      '';
    };
    # Bash stays the login shell, and interactive bash hands over to fish as
    # Omarchy's omarchy-setup-fish has ~/.bashrc do: not for bash -c, shells
    # started from fish or nested shells. For people, not root, whose
    # ~/.bashrc Omarchy leaves alone. Hotaru starts its chosen shell itself;
    # its PID marker prevents this handoff from replacing an explicit Bash.
    programs.bash.interactiveShellInit = lib.mkBefore ''
      if [[ $EUID -ne 0 && $PPID != ''${HOTARU_SHELL_PARENT:-} && $(${pkgs.procps}/bin/ps --no-header --pid=$PPID --format=comm) != "fish" && -z ''${BASH_EXECUTION_STRING} && ''${SHLVL} == 1 ]]; then
        shopt -q login_shell && LOGIN_OPTION='--login' || LOGIN_OPTION=""
        exec ${lib.getExe config.programs.fish.package} $LOGIN_OPTION
      fi
    '';
  };
}
