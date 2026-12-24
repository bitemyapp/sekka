# The live media's boot menus are written by Nixpkgs's iso-image.nix, which has
# no option for their entries. Two things are changed in the files it makes,
# before they go into the image:
#
# - Memtest86+ under UEFI. The entry loads it with GRUB's `linux` command.
#   GRUB 2.14 gives an x86 image whose PE header says image version 0, as
#   Memtest86+ 9.00's does, to its older loader, which enters it as a Linux
#   kernel without its EFI stub (grub-core/loader/efi/linux.c). Under OVMF
#   that ended in a page fault inside GRUB. Memtest86+ is an EFI application,
#   and `chainloader` starts it. The BIOS menu's entry works and is left
#   alone.
# - The three "Rotate framebuffer" entries, in both menus. They pass
#   fbcon=rotate, which turns the kernel's text console only. The live session
#   is a desktop, and it stayed upright.
#
# Every step fails the build when the text it expects is gone, so a Nixpkgs
# update that rewrites the menus is noticed here and not on someone's machine.
{
  pkgs,
  # Nixpkgs's system.build.isoImage.
  iso,
  # The kernel parameter of the "Disable display-manager" entry, which
  # modules/live-text-console.nix acts on.
  textLoginParameter,
}:
let
  inherit (pkgs) lib;
  # A submenu holds menu entries and hidden entries, each closed by a line that
  # is a lone brace.
  grubRotate = pkgs.writeText "drop-rotate-submenus.awk" ''
    /^[ \t]*submenu "Rotate framebuffer / { depth = 0; dropping = 1; dropped++ }
    dropping {
      if ($0 ~ /\{[ \t]*$/) depth++
      if ($0 ~ /^[ \t]*\}[ \t]*$/ && --depth == 0) dropping = 0
      next
    }
    { print }
    END {
      if (dropped != 3) {
        print "expected 3 Rotate framebuffer submenus in grub.cfg, found " dropped + 0 > "/dev/stderr"
        exit 1
      }
    }
  '';
  isolinuxRotate = pkgs.writeText "drop-rotate-menus.awk" ''
    /^MENU BEGIN Rotate framebuffer / { dropping = 1; dropped++ }
    dropping {
      if ($0 ~ /^MENU END[ \t]*$/) dropping = 0
      next
    }
    { print }
    END {
      if (dropped != 3) {
        print "expected 3 Rotate framebuffer menus in isolinux.cfg, found " dropped + 0 > "/dev/stderr"
        exit 1
      }
    }
  '';
  saysTextLogin = file: ''
    if ! grep -qF -- ${lib.escapeShellArg textLoginParameter} ${file}; then
      echo "${file}: no entry passes ${textLoginParameter}, which modules/live-text-console.nix acts on" >&2
      exit 1
    fi
  '';
  # /EFI: GRUB's own files, read when the firmware starts it from the disc.
  efiDirectory =
    source:
    pkgs.runCommand "sekka-iso-efi-directory"
      {
        nativeBuildInputs = [
          pkgs.buildPackages.gawk
          pkgs.buildPackages.grub2
        ];
      }
      ''
        cp -r ${source} $out
        chmod -R u+w $out
        cfg=$out/BOOT/grub.cfg
        substituteInPlace $cfg --replace-fail \
          'linux ($root)/boot/memtest.bin' 'chainloader ($root)/boot/memtest.bin'
        awk -f ${grubRotate} $cfg > grub.cfg
        cp grub.cfg $cfg
        ${saysTextLogin "$cfg"}
        grub-script-check $cfg
      '';
  # /boot/efi.img: the same files as a FAT image, read when the firmware
  # starts GRUB from the image's EFI partition, as from a USB drive.
  efiImage =
    directory: image:
    pkgs.runCommand "sekka-iso-efi-image"
      {
        nativeBuildInputs = [
          pkgs.buildPackages.mtools
          pkgs.buildPackages.libfaketime
          pkgs.buildPackages.dosfstools
        ];
      }
      ''
        cp ${image} $out
        chmod u+w $out
        cp ${directory}/BOOT/grub.cfg grub.cfg
        # As iso-image.nix writes its files, for the same bytes on every build.
        touch --date=2000-01-01 grub.cfg
        faketime "2000-01-01 00:00:00" mcopy -o -pm -i $out grub.cfg ::/EFI/BOOT/grub.cfg
        fsck.vfat -vn $out
        mcopy -i $out ::/EFI/BOOT/grub.cfg written.cfg
        cmp written.cfg ${directory}/BOOT/grub.cfg
      '';
  isolinuxCfg =
    source:
    pkgs.runCommand "isolinux.cfg" { nativeBuildInputs = [ pkgs.buildPackages.gawk ]; } ''
      awk -f ${isolinuxRotate} ${source} > $out
      ${saysTextLogin "$out"}
    '';
  menus =
    contents:
    let
      at =
        target:
        let
          found = lib.filter (entry: entry.target == target) contents;
        in
        assert lib.assertMsg (lib.length found == 1)
          "iso-boot-menu.nix: expected one ${target} among the image's files, found ${toString (lib.length found)}";
        (lib.head found).source;
      directory = efiDirectory (at "/EFI");
      image = efiImage directory (at "/boot/efi.img");
      isolinux = isolinuxCfg (at "/isolinux/isolinux.cfg");
    in
    map (
      entry:
      if entry.target == "/EFI" then
        entry // { source = directory; }
      else if entry.target == "/boot/efi.img" then
        entry // { source = image; }
      else if entry.target == "/isolinux/isolinux.cfg" then
        entry // { source = isolinux; }
      else
        entry
    ) contents;
in
iso.override (old: {
  contents = menus old.contents;
})
