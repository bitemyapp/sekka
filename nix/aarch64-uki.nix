# A unified kernel image for one ARM boot configuration: its kernel and
# initrd behind systemd-stub, with every device tree in `trees` (see
# aarch64-device-trees.nix) as a .dtbauto section and their hardware IDs as
# .hwids. On a machine whose firmware gives no device tree, systemd-stub
# computes its hardware IDs from SMBIOS and installs the tree they name; with
# no match it boots as before, on the firmware's ACPI. Where the firmware
# gives a tree, systemd-stub replaces it only with a bundled tree of the same
# first compatible.
#
# The media's images have no .cmdline section: GRUB passes each entry's
# arguments (aarch64-live-menu.nix).
{
  buildPkgs,
  name,
  stub,
  linux,
  initrd,
  uname,
  osRelease,
  trees,
  cmdline ? null,
}:
buildPkgs.runCommand "${name}.efi"
  {
    nativeBuildInputs = [ buildPkgs.systemdUkify ];
  }
  ''
    dtbs=()
    while IFS= read -r -d "" dtb; do
      dtbs+=("--devicetree-auto=$dtb")
    done < <(find ${trees}/dtbs -name '*.dtb' -print0 | sort -z)
    (( ''${#dtbs[@]} > 0 ))
    ukify build \
      --efi-arch=aa64 \
      --stub=${stub} \
      --linux=${linux} \
      --initrd=${initrd} \
      --uname=${uname} \
      --os-release=@${osRelease} \
      --hwids=${trees}/hwids \
      ${
        buildPkgs.lib.optionalString (cmdline != null) "--cmdline=${buildPkgs.lib.escapeShellArg cmdline}"
      } \
      "''${dtbs[@]}" \
      --output="$out"
  ''
