# Retain the normal DMA-BUF path and retry failed allocations using ARGB8888
# and the matching primary DRM node for software GBM. Revisit this patch when
# updating hyprtoolkit; the launcher software-rendering VM check must pass.
# The 0.6 copy stays for a Nixpkgs that still has 0.6 (main's lock until the
# nightly moves it), and goes once nothing does.
final: prev: {
  hyprtoolkit = prev.hyprtoolkit.overrideAttrs (old: {
    patches = (old.patches or [ ]) ++ [
      (
        if prev.lib.versionOlder old.version "0.7" then
          ../patches/hyprtoolkit-buffer-allocation-0.6.patch
        else
          ../patches/hyprtoolkit-buffer-allocation.patch
      )
    ];
  });
}
