# SPDX-License-Identifier: GPL-3.0-or-later
# The shell terminals open in. With Aizome it is bash set up as Sekka's fish
# was (./bash): Omarchy's Starship prompt and readline settings, fzf
# searches, zoxide and eza. Omarchy's fish (./fish) stays a choice, and
# systems that chose it keep it. Other desktops keep plain bash, as NixOS
# sets it up. Bash stays the login shell and runs scripts whichever it is.
# Imported by applications.nix, whose packages the tools are.
{
  config,
  options,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.calamares;
  aizome = builtins.elem "aizome" (cfg.desktops or [ ]);
in
{
  imports = [
    ./bash
    ./fish
  ];
  # Decided on purpose, not overlooked (the project's owner, 2027-01-01):
  # Tatami keeps plain bash, though Omarchy, which it follows, sets up bash.
  # A change is not a fix: raise it with the owner. DEVELOPERS.md ("The
  # terminal shell", "Decided on purpose") says what it costs, and
  # checks.terminal-shell fails without it.
  options.calamares.terminalShell = lib.mkOption {
    type = lib.types.enum [
      "bash"
      "fish"
      "plain"
    ];
    default =
      if cfg.fish.enable == true then
        "fish"
      else if cfg.fish.enable == null && aizome then
        "bash"
      else
        "plain";
    defaultText = lib.literalExpression ''
      if config.calamares.fish.enable == true then "fish"
      else if config.calamares.fish.enable == null
        && builtins.elem "aizome" config.calamares.desktops then "bash"
      else "plain"
    '';
    description = ''
      The shell terminals open in. `bash`: bash with Omarchy's Starship
      prompt and readline settings (history search on ↑ and ↓, Tab cycling
      through completions), fzf searches, zoxide and eza. `fish`:
      fish set up as Omarchy sets it up. `plain`: bash as NixOS sets it up.
      Bash stays the login shell and runs scripts either way. `bash` by
      default with Aizome; `fish` where calamares.fish.enable is set, or
      where "fish" was chosen among the installer's applications.
    '';
  };
  config = lib.mkMerge [
    {
      # A default, not a person's Hotaru override. Keep it explicit even when
      # fish is installed separately. Hotaru rereads this for each new pane,
      # so switching the system also updates already-open terminals.
      environment.etc."xdg/aizome/hotaru-shell".text = "${
        lib.getExe (
          if cfg.terminalShell == "fish" then config.programs.fish.package else pkgs.bashInteractive
        )
      }\n";
    }
    # Yukimi can change it, after Sekka's desktops and login screen.
    (lib.optionalAttrs (options.programs ? yukimi) {
      programs.yukimi.choices = lib.mkAfter [
        {
          setting = "calamares.terminalShell";
          title = "Terminal shell";
          value = cfg.terminalShell;
          options = [
            {
              id = "bash";
              title = "bash";
              detail = "The Starship prompt, history search on the arrow keys, fzf search, zoxide and eza.";
            }
            {
              id = "fish";
              title = "fish";
              detail = "Set up as Omarchy sets it up: Starship prompt, vi keys, fzf search, zoxide and eza.";
            }
            {
              id = "plain";
              title = "Plain bash";
              detail = "Bash as NixOS sets it up. An explicit shell in Hotaru's configuration takes precedence.";
            }
          ];
        }
      ];
    })
  ];
}
