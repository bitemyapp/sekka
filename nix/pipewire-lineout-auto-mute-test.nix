# Check that analog-output-lineout.conf disables ALSA Auto-Mute Mode and that
# Sekka's WirePlumber links against the patched PipeWire/libspa-alsa package.
{
  pkgs,
  patched,
  patchedWireplumber,
}:
pkgs.runCommand "sekka-pipewire-lineout-auto-mute"
  {
    nativeBuildInputs = [
      pkgs.python3
      pkgs.binutils
    ];
    exportReferencesGraph = [
      "wireplumber-closure"
      patchedWireplumber
    ];
  }
  ''
    python3 ${../tests/check_pipewire_lineout_auto_mute.py} \
      --pipewire ${patched} \
      --wireplumber ${patchedWireplumber} \
      --unpatched-pipewire ${pkgs.pipewire} \
      --wireplumber-closure wireplumber-closure
    touch "$out"
  ''
