# The HP OmniBook 5 16-bf1xxx (Snapdragon X2 Elite X2E-84-100, the Mahua die)
# has no device tree upstream. Its only one is a community bring-up, built
# from this model's ACPI tables, PEP power tables and HP driver pack and run
# on one laptop (16-bf1107nr, BIOS F.06):
# https://github.com/theflyingrahul/linux-hp-omnibook-5-glymur, BSD-3-Clause.
# Experimental: the project itself asks that it be used on this model only,
# which Sekka's hardware IDs and SMBIOS check ensure.
#
# It targets Qualcomm's qcom-next tree; here it compiles against the kernel's
# own mahua.dtsi (Linux 7.4) with three of the project's Glymur DT fixes that
# 7.4-rc5 lacks (USB PHY interrupts, the USB2 clock, idle-state names). The
# board files also disable CoreSight trace and Iris video nodes that only
# qcom-next has; overrides of such nodes, and only those, are dropped when
# this kernel's tree lacks them.
{
  dtc,
  fetchurl,
  kernel,
  runCommandCC,
}:
let
  revision = "3905fb2007e8b4e8da42694c1d584d28960bad20";
  source =
    path: hash:
    fetchurl {
      url = "https://raw.githubusercontent.com/theflyingrahul/linux-hp-omnibook-5-glymur/${revision}/${path}";
      inherit hash;
    };
  boardDtsi = source "dts/qcom/mahua-hp-omnibook-5-bf1xxx.dtsi" "sha256-80k35MmX+Ylfya89Ud5A97jivRxVq1YhUYP0UVgnq/U=";
  boardDts = source "dts/qcom/mahua-hp-omnibook-5-bf1xxx.dts" "sha256-JDJgnPm1/f64FjxE08pQNdrJjPCP2A4+jAmFg8n+u6I=";
  dtFixes = [
    (source "patches/kernel/backports/0072-arm64-dts-qcom-Fix-USB-interrupts-in-Glymur-DT.patch" "sha256-roxjeDSfcCp4fY/WiITOhC0pzF3eaQM+OFt4YNY0+Sg=")
    (source "patches/kernel/backports/0073-arm64-dts-qcom-glymur-Refrain-from-overclocking-the-.patch" "sha256-yhbqzCOIt6W83RTko+gAHRtI0Fc8NT8Iwj8GEJZJgHU=")
    (source "patches/kernel/backports/0075-arm64-dts-qcom-glymur-Add-domain-idle-state-names.patch" "sha256-RD2xN5Ch7pKAcNP6d8JQYrUMwB8R9z1mD6l1yP5Whhw=")
  ];
in
runCommandCC "hp-omnibook-5-16-dtb-${kernel.version}" { nativeBuildInputs = [ dtc ]; } ''
  if [[ -d ${kernel.src} ]]; then
    mkdir -p include/uapi/linux arch/arm64/boot/dts
    cp -r ${kernel.src}/include/dt-bindings include/
    cp ${kernel.src}/include/uapi/linux/input-event-codes.h include/uapi/linux/
    cp -r ${kernel.src}/arch/arm64/boot/dts/qcom arch/arm64/boot/dts/
    chmod -R u+w include arch
  else
    tar -xf ${kernel.src} --strip-components=1 --wildcards \
      '*/include/dt-bindings/*' '*/include/uapi/linux/input-event-codes.h' \
      '*/arch/arm64/boot/dts/qcom/*'
  fi
  qcom=arch/arm64/boot/dts/qcom
  test -f "$qcom/mahua.dtsi"
  for fix in ${toString dtFixes}; do
    patch -p1 --forward < "$fix"
  done
  cp ${boardDtsi} "$qcom/mahua-hp-omnibook-5-bf1xxx.dtsi"
  cp ${boardDts} "$qcom/mahua-hp-omnibook-5-bf1xxx.dts"
  chmod u+w "$qcom"/mahua-hp-omnibook-5-bf1xxx.dts*

  compile() {
    "$CC" -E -nostdinc -undef -D__DTS__ -x assembler-with-cpp \
      -Iinclude -Iarch/arm64/boot/dts "$qcom/mahua-hp-omnibook-5-bf1xxx.dts" -o board.pp &&
      dtc -I dts -O dtb -o board.dtb board.pp 2> dtc.log
  }
  # dtc names missing nodes a batch at a time.
  for round in 1 2 3 4 5 6; do
    compile && break
    missing=$(grep -oE 'Label or path [^ ]+ not found' dtc.log | awk '{print $4}' | sort -u || true)
    if [[ -z $missing ]]; then cat dtc.log >&2; exit 1; fi
    for node in $missing; do
      case $node in
        /etm-*|/soc@0/funnel@*|/soc@0/replicator@*|/soc@0/tmc@*) head="&{$node} {" ;;
        iris) head="&iris {" ;;
        *) echo "The board files refer to $node, which this kernel's tree lacks." >&2; exit 1 ;;
      esac
      for f in "$qcom"/mahua-hp-omnibook-5-bf1xxx.dts*; do
        awk -v head="$head" '$0 == head { skip = 1 } !skip { print } skip && /^\};$/ { skip = 0 }' "$f" > "$f.new"
        mv "$f.new" "$f"
      done
    done
  done
  compile || { cat dtc.log >&2; exit 1; }
  test "$(fdtget board.dtb / compatible)" = 'hp,omnibook-5-16-bf1xxx qcom,mahua'
  # Mahua has two clusters of six cores: no Glymur third cluster.
  test "$(fdtget -l board.dtb /cpus | grep -c '^cpu@')" = 12
  install -Dm444 board.dtb "$out/qcom/mahua-hp-omnibook-5-bf1xxx.dtb"
''
