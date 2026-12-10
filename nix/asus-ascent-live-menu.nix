# Nixpkgs writes a GRUB menu into both the El Torito EFI image and the ISO
# filesystem. Keep those copies identical, and use the board specialisation's
# generated kernel, stage 1, init and boot arguments in every submenu.
{
  pkgs,
  contents,
  config,
}:
let
  inherit (pkgs) lib;
  find =
    target:
    (lib.findSingle (
      file: file.target == target
    ) (throw "missing ISO file: ${target}") (throw "duplicate ISO file: ${target}") contents).source;
  tree = pkgs.callPackage ./asus-ascent-qn10-dtb.nix {
    kernel = config.boot.kernelPackages.kernel;
  };
  dtb = "/boot/dtb/qcom/glymur-asus-ascent-qn10.dtb";
  patched =
    pkgs.runCommand "sekka-asus-ascent-grub"
      {
        nativeBuildInputs = [
          pkgs.grub2_efi
          pkgs.mtools
          pkgs.python3
          pkgs.libfaketime
        ];
      }
      ''
        mkdir -p "$out/EFI"
        cp -R ${find "/EFI"}/. "$out/EFI/"
        cp ${find "/boot/efi.img"} "$out/efi.img"
        chmod -R u+w "$out"
        cfg="$out/EFI/BOOT/grub.cfg"
        mcopy -i "$out/efi.img" ::/EFI/BOOT/grub.cfg esp.cfg
        cmp esp.cfg "$cfg"
        # GRUB embeds the linux module. Its ARM64 dependency registers devicetree.
        grep -qx 'devicetree: fdt' ${pkgs.grub2_efi}/lib/grub/arm64-efi/command.lst
        grep -Eq '^linux:.*\bfdt\b' ${pkgs.grub2_efi}/lib/grub/arm64-efi/moddep.lst
        python3 ${./asus-ascent-grub.py} "$cfg" \
          "/boot/${config.boot.kernelPackages.kernel}/${config.system.boot.loader.kernelFile}" \
          "/boot/${config.system.build.initialRamdisk}/${config.system.boot.loader.initrdFile}" \
          "init=${config.system.build.toplevel}/init" ${dtb}
        grub-script-check "$cfg"
        touch -d 2000-01-01 "$cfg"
        faketime 2000-01-01 mcopy -m -o -i "$out/efi.img" "$cfg" ::/EFI/BOOT/grub.cfg
        mcopy -i "$out/efi.img" ::/EFI/BOOT/grub.cfg final.cfg
        cmp final.cfg "$cfg"
      '';
in
map (
  file:
  if file.target == "/EFI" then
    file // { source = "${patched}/EFI"; }
  else if file.target == "/boot/efi.img" then
    file // { source = "${patched}/efi.img"; }
  else
    file
) contents
++ [
  {
    source = "${tree}/qcom/glymur-asus-ascent-qn10.dtb";
    target = dtb;
  }
]
