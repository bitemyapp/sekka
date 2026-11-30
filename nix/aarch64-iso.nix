# Nixpkgs supplies the AA64 GRUB EFI image and the live filesystem. Its
# isohybrid USB layout requires an x86 BIOS MBR. On ARM the firmware reads
# a GPT EFI System Partition directly. Point El Torito at the same ESP so
# optical and raw USB boots load the same program.
{
  pkgs,
  iso,
  contents,
}:
let
  inherit (pkgs) lib;
  verified = import ./verified-iso.nix { inherit pkgs iso; };
  esp =
    (lib.findSingle (file: file.target == "/${iso.efiBootImage}")
      (throw "ARM ISO missing its EFI boot image")
      (throw "ARM ISO has multiple EFI boot images")
      contents
    ).source;
  upstream = builtins.readFile verified.buildCommandPath;
  flags = "\${efiBootFlags}";
in
assert iso.efiBootable && !iso.bootable && !iso.usbBootable && !iso.compressImage;
assert lib.hasInfix flags upstream;
verified.overrideAttrs (old: {
  nativeBuildInputs = old.nativeBuildInputs ++ [
    pkgs.mtools
    pkgs.python3
  ];
  buildCommandPath = pkgs.writeText "make-sekka-aarch64-iso.sh" (
    builtins.replaceStrings
      [ flags ]
      [
        # -partition_offset gives the data partition its own ISO9660 volume
        # descriptors. Stage 1 can mount /dev/disk/by-label on a flashed USB.
        ''
          -no-pad -partition_offset 16 -append_partition 2 0xef ${esp} -appended_part_as_gpt
          -e --interval:appended_partition_2:all:: -no-emul-boot''
      ]
      upstream
    + ''
      python3 ${./verify-aarch64-iso.py} "$out/iso/$isoName" "$volumeID" \
        > "$out/nix-support/aarch64-boot-layout.json"
    ''
  );
})
