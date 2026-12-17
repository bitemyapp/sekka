# The ARM media's boot path picks a device tree by hardware ID: the same
# image builder (aarch64-uki.nix), under AAVMF, on QEMU's virt board. Its
# firmware describes the machine in ACPI only, as Snapdragon laptops' does.
#
# The image carries QEMU's own tree, renamed sekka,dtbauto-test, behind the
# hardware ID of one SMBIOS manufacturer and product (systemd's CHID type 9;
# systemd-stub matches types 3 to 11 and the panel ones, never 12 to 14).
# Booted as that machine, Linux must run on the tree and not ACPI; as
# another product of the same manufacturer, on ACPI with no tree.
{ pkgs }:
let
  inherit (pkgs) lib;
  manufacturer = "SekkaDtbautoTest";
  product = "Matched";
  # The machine both runs use; QEMU's tree describes exactly this one.
  machine = "-machine virt,gic-version=3 -accel kvm -cpu host -m 1024 -smp 2 -nodefaults -display none";
  kernel = pkgs.linuxPackages.kernel;
  init = pkgs.writeScript "init" ''
    #!${pkgs.busybox}/bin/sh
    export PATH=${pkgs.busybox}/bin
    mkdir -p /proc /sys
    mount -t proc proc /proc
    mount -t sysfs sys /sys
    if [ -e /proc/device-tree/compatible ]; then
      echo "SEKKA-TREE: $(tr '\000' ' ' < /proc/device-tree/compatible)"
    else
      echo "SEKKA-TREE: none"
    fi
    if [ -d /sys/firmware/acpi/tables ]; then echo "SEKKA-ACPI: yes"; else echo "SEKKA-ACPI: no"; fi
    poweroff -f || true
  '';
  initrd = pkgs.makeInitrd {
    contents = [
      {
        object = init;
        symlink = "/init";
      }
    ];
  };
  trees =
    pkgs.runCommand "sekka-dtbauto-test-trees"
      {
        nativeBuildInputs = [
          pkgs.qemu
          pkgs.dtc
          pkgs.python3
        ];
        requiredSystemFeatures = [ "kvm" ];
      }
      ''
        qemu-system-aarch64 ${machine} -machine dumpdtb=virt.dtb
        fdtput -t s virt.dtb / compatible sekka,dtbauto-test linux,dummy-virt
        # The firmware keeps its variables in this flash, and AAVMF hides it
        # from an operating system it hands a tree; Linux using it as well
        # leaves the firmware unable to power off.
        fdtput -t s virt.dtb /flash@0 status disabled
        mkdir -p "$out/dtbs/test" "$out/hwids"
        cp virt.dtb "$out/dtbs/test/sekka-dtbauto-test.dtb"
        # systemd's CHID: SHA-1 over its namespace and the UTF-16LE fields,
        # as a version 5 UUID (src/fundamental/chid.c).
        python3 -I - > "$out/hwids/test.json" <<'EOF'
        import hashlib, json, uuid
        namespace = uuid.UUID("70ffd812-4c7f-4c7d-0000-000000000000")
        digest = hashlib.sha1(namespace.bytes + "${manufacturer}&${product}".encode("utf-16-le")).digest()
        print(json.dumps({"type": "devicetree", "name": "Sekka dtbauto test",
                          "compatible": "sekka,dtbauto-test",
                          "hwids": [str(uuid.UUID(bytes=digest[:16], version=5))]}, indent=4))
        EOF
      '';
  image = import ./aarch64-uki.nix {
    buildPkgs = pkgs;
    name = "sekka-dtbauto-test";
    stub = "${pkgs.systemd}/lib/systemd/boot/efi/linuxaa64.efi.stub";
    linux = "${kernel}/${kernel.target}";
    initrd = "${initrd}/initrd";
    uname = kernel.modDirVersion;
    osRelease = pkgs.writeText "os-release" ''
      NAME=Sekka
      ID=sekka
    '';
    inherit trees;
    cmdline = "console=ttyAMA0 panic=-1 quiet";
  };
in
pkgs.runCommand "aarch64-dtbauto-test"
  {
    nativeBuildInputs = [ pkgs.qemu ];
    requiredSystemFeatures = [ "kvm" ];
  }
  ''
    boot() {
      cp ${pkgs.OVMF.fd}/FV/AAVMF_VARS.fd "$1.vars"
      chmod u+w "$1.vars"
      qemu-system-aarch64 ${machine} -serial "file:$1.serial" \
        -drive if=pflash,format=raw,readonly=on,file=${pkgs.OVMF.fd}/FV/AAVMF_CODE.fd \
        -drive if=pflash,format=raw,file="$1.vars" \
        -smbios "type=1,manufacturer=${manufacturer},product=$2" \
        -kernel ${image} < /dev/null &
      qemu=$!
      # On QEMU's tree the firmware cannot power the guest off, so stop it
      # once it has reported.
      for _ in $(seq 300); do
        grep -q '^SEKKA-ACPI:' "$1.serial" 2>/dev/null && break
        sleep 1
      done
      kill "$qemu" 2>/dev/null || true
      wait "$qemu" || true
      tr -d '\r' < "$1.serial" | tee "$1.log"
    }
    boot matched ${product}
    grep -q 'SEKKA-TREE: sekka,dtbauto-test linux,dummy-virt' matched.log
    grep -q 'SEKKA-ACPI: no' matched.log
    boot other Unmatched
    grep -q 'SEKKA-TREE: none' other.log
    grep -q 'SEKKA-ACPI: yes' other.log
    mkdir "$out"
    cp matched.log other.log "$out/"
  ''
