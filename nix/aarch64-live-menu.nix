# The ARM media's boot path. Nixpkgs writes one GRUB menu into the ISO
# filesystem and the El Torito EFI image; both copies get the same changes
# (aarch64-grub.py): each entry starts its configuration's unified kernel image
# (aarch64-uki.nix), which applies the device tree the machine's hardware IDs
# name, and Sekka's boards get their kernel arguments from SMBIOS. GRUB loads
# its smbios module from beside grub.cfg, as the image Nixpkgs builds lacks it.
{
  buildPkgs,
  installer,
  contents,
}:
let
  inherit (installer) config pkgs;
  inherit (pkgs) lib;
  find =
    target:
    (lib.findSingle (
      file: file.target == target
    ) (throw "missing ISO file: ${target}") (throw "duplicate ISO file: ${target}") contents).source;
  configs = [ config ] ++ map (s: s.configuration) (builtins.attrValues config.specialisation);
  image = c: "/boot/${c.boot.kernelPackages.kernel}/${c.system.boot.loader.kernelFile}";
  initrd = c: "/boot/${c.system.build.initialRamdisk}/${c.system.boot.loader.initrdFile}";
  # One image per distinct kernel and initrd; configurations differing only
  # in their system share one.
  key = c: builtins.unsafeDiscardStringContext "${image c} ${initrd c}";
  distinct = lib.attrValues (lib.listToAttrs (map (c: lib.nameValuePair (key c) c) configs));
  ukis = lib.imap0 (index: c: {
    key = key c;
    target = "/boot/uki/sekka-${toString index}.efi";
    source = import ./aarch64-uki.nix {
      inherit buildPkgs;
      name = "sekka-${c.boot.kernelPackages.kernel.version}-${toString index}";
      stub = "${c.systemd.package}/lib/systemd/boot/efi/linuxaa64.efi.stub";
      linux = "${c.boot.kernelPackages.kernel}/${c.system.boot.loader.kernelFile}";
      initrd = "${c.system.build.initialRamdisk}/${c.system.boot.loader.initrdFile}";
      uname = c.boot.kernelPackages.kernel.modDirVersion;
      osRelease = buildPkgs.writeText "os-release" c.environment.etc."os-release".text;
      trees = c.system.build.sekkaDeviceTrees;
    };
  }) distinct;
  boards = import ./aarch64-boards.nix {
    inherit pkgs;
    inherit (config.boot.kernelPackages) kernel;
  };
  boardArgs = lib.mapAttrsToList (_: board: {
    inherit (board.smbios) manufacturer product;
    # Snapdragon firmware reports a TPM that Linux has no driver for.
    args = board.kernelParams ++ [ "systemd.tpm2_wait=0" ];
  }) boards;
  grubModules = "${pkgs.grub2_efi}/lib/grub/${pkgs.grub2_efi.grubTarget}";
  patched =
    buildPkgs.runCommand "sekka-aarch64-grub"
      {
        nativeBuildInputs = [
          buildPkgs.grub2_efi
          buildPkgs.mtools
          buildPkgs.python3
          buildPkgs.libfaketime
        ];
        ukisJson = builtins.toJSON (lib.listToAttrs (map (u: lib.nameValuePair u.key u.target) ukis));
        boardsJson = builtins.toJSON boardArgs;
        passAsFile = [
          "ukisJson"
          "boardsJson"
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
        # The image's GRUB has chain, test and extcmd built in; smbios
        # needs only extcmd.
        grep -qx 'chainloader: chain' ${grubModules}/command.lst
        grep -qx 'smbios: extcmd' ${grubModules}/moddep.lst
        python3 ${./aarch64-grub.py} "$cfg" "$ukisJsonPath" "$boardsJsonPath"
        grub-script-check "$cfg"
        install -Dm444 ${grubModules}/smbios.mod "$out/EFI/BOOT/${pkgs.grub2_efi.grubTarget}/smbios.mod"
        touch -d 2000-01-01 "$cfg" "$out/EFI/BOOT/${pkgs.grub2_efi.grubTarget}/smbios.mod"
        faketime 2000-01-01 mmd -i "$out/efi.img" ::/EFI/BOOT/${pkgs.grub2_efi.grubTarget}
        faketime 2000-01-01 mcopy -m -o -i "$out/efi.img" \
          "$out/EFI/BOOT/${pkgs.grub2_efi.grubTarget}/smbios.mod" ::/EFI/BOOT/${pkgs.grub2_efi.grubTarget}/smbios.mod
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
++ map (u: { inherit (u) source target; }) ukis
