# Fix the audio service without rebuilding applications against new client
# libraries. `sekka-pipewire-daemon` retains PipeWire's protocol and ABI
# version; `sekka-wireplumber` links WirePlumber against it so `libspa-alsa`
# loads Sekka's patched ALSA Card Profile mixer paths instead of unpatched
# `pkgs.pipewire`.
final: prev: {
  sekka-pipewire-daemon = prev.pipewire.overrideAttrs (old: {
    patches = (old.patches or [ ]) ++ [
      ../patches/pipewire-x11-bell-disconnect.patch
      ../patches/pipewire-acp-lineout-auto-mute.patch
    ];
  });

  sekka-wireplumber = prev.wireplumber.override {
    pipewire = final.sekka-pipewire-daemon;
  };
}
