# QN10, its chip-on-board wiring and its Glymur PCIe PHY description landed
# together after the default kernel's 7.3 series. Keep the board opt-in and
# compile against the default kernel's remaining bindings and PMIC includes.
{
  dtc,
  fetchurl,
  linux_latest,
  runCommandCC,
}:
let
  revision = "dde0308a2f8867806a444df1fdd7e685b1c56d5b";
  source =
    name: hash:
    fetchurl {
      inherit name hash;
      url = "https://raw.githubusercontent.com/torvalds/linux/${revision}/arch/arm64/boot/dts/qcom/${name}";
    };
  board = source "glymur-asus-ascent-qn10.dts" "sha256-pgIs9rEUFpLsBhVanN7CtgVS/pSdwXHdfRhOmY8Iz/o=";
  carrier = source "glymur-cob.dtsi" "sha256-S3Jxm+QLebG0LqV9qU+u/tzc4vlH3JGbYIHwfoPGoUA=";
  soc = source "glymur.dtsi" "sha256-6NBIQL8iRvEnUV6toylH6f/ccYXvyqGaKU/+x3B6lck=";
in
runCommandCC "asus-ascent-qn10-dtb-${linux_latest.version}" { nativeBuildInputs = [ dtc ]; } ''
  tar -xf ${linux_latest.src} --strip-components=1 --wildcards \
    '*/include/dt-bindings/*' '*/include/uapi/linux/input-event-codes.h' \
    '*/arch/arm64/boot/dts/qcom/*'
  qcom=arch/arm64/boot/dts/qcom
  # Once the locked kernel ships this board, its complete DT source wins.
  if [[ ! -f "$qcom/glymur-asus-ascent-qn10.dts" ]]; then
    cp ${board} "$qcom/glymur-asus-ascent-qn10.dts"
    cp ${carrier} "$qcom/glymur-cob.dtsi"
    cp ${soc} "$qcom/glymur.dtsi"
  fi
  "$CC" -E -nostdinc -undef -D__DTS__ -x assembler-with-cpp \
    -Iinclude -Iarch/arm64/boot/dts "$qcom/glymur-asus-ascent-qn10.dts" -o board.pp
  mkdir -p "$out/qcom"
  dtb="$out/qcom/glymur-asus-ascent-qn10.dtb"
  dtc -I dts -O dtb -o "$dtb" board.pp
  test "$(fdtget "$dtb" / compatible)" = 'asus,ascent-qn10 qcom,glymur'
''
