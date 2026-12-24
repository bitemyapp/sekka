# Read the boot menus out of the built image (nix/iso-boot-menu.nix): the
# files GRUB and isolinux will read, not the derivations that made them.
# Nothing is booted; the entries themselves are tried in virtual machines
# during ISO qualification.
{
  pkgs,
  # packages.iso.
  iso,
  textLoginParameter,
}:
pkgs.runCommand "sekka-iso-boot-menu"
  {
    nativeBuildInputs = [
      pkgs.libarchive
      pkgs.mtools
    ];
  }
  ''
    image=$(echo ${iso}/iso/*.iso)
    test -f "$image"
    bsdtar -xOf "$image" EFI/BOOT/grub.cfg > grub.cfg
    bsdtar -xOf "$image" boot/efi.img > efi.img
    bsdtar -xOf "$image" isolinux/isolinux.cfg > isolinux.cfg
    mcopy -i efi.img ::/EFI/BOOT/grub.cfg partition.cfg

    echo "The disc's GRUB menu and the EFI partition's are the same file"
    cmp grub.cfg partition.cfg

    echo "Memtest86+ is on the media, chainloaded under UEFI and loaded as a kernel under BIOS"
    bsdtar -tf "$image" boot/memtest.bin
    grep -F 'chainloader ($root)/boot/memtest.bin' grub.cfg
    ! grep -F 'linux ($root)/boot/memtest.bin' grub.cfg
    grep -Fx 'LINUX /boot/memtest.bin' isolinux.cfg

    echo "No entry rotates only the text console"
    ! grep -i -e rotate -e fbcon grub.cfg isolinux.cfg

    echo "The entry that turns the desktop off passes what the live session acts on"
    grep -F 'submenu "Disable display-manager"' grub.cfg
    grep -Fx 'MENU BEGIN Disable display-manager' isolinux.cfg
    for menu in grub.cfg isolinux.cfg; do
      grep -c -F -- ${pkgs.lib.escapeShellArg textLoginParameter} "$menu"
    done

    mkdir $out
    cp grub.cfg isolinux.cfg $out/
  ''
