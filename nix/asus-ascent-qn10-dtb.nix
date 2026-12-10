# QN10, its chip-on-board wiring and its Glymur PCIe PHY description landed
# in qcom/linux.git for-next after 7.4-rc5. Keep the board opt-in and compile
# against the QN10 kernel's bindings and PMIC includes, applying two small DT
# fixes needed on live/installed systems without Windows-extracted ADSP blobs:
#
# - Default usb_0/1/2 (Type-C) to host mode so USB-C ports work before UCSI
#   starts (UCSI can still switch roles once ADSP firmware is present).
# - Mark adsp_rpc_remote_heap_mem as no-map (upstream qcom/linux d42428bb7203)
#   so movable HLOS/zram allocations never touch ADSP memory.
{
  dtc,
  fetchurl,
  linux_testing,
  kernel ? linux_testing,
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
runCommandCC "asus-ascent-qn10-dtb-${kernel.version}" { nativeBuildInputs = [ dtc ]; } ''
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
  # Once the locked kernel ships this board, its complete DT source wins.
  if [[ ! -f "$qcom/glymur-asus-ascent-qn10.dts" ]]; then
    cp ${board} "$qcom/glymur-asus-ascent-qn10.dts"
    cp ${carrier} "$qcom/glymur-cob.dtsi"
    cp ${soc} "$qcom/glymur.dtsi"
  fi
  chmod u+w "$qcom/glymur-asus-ascent-qn10.dts"
  cat >> "$qcom/glymur-asus-ascent-qn10.dts" <<'EOF'

/* Desktop fallback: keep Type-C ports usable in host mode without ADSP/UCSI. */
&usb_0 {
	role-switch-default-mode = "host";
};

&usb_1 {
	role-switch-default-mode = "host";
};

&usb_2 {
	role-switch-default-mode = "host";
};

/* Upstream qcom/linux d42428bb7203: prevent movable/zram pages from using ADSP heap. */
&adsp_rpc_remote_heap_mem {
	/delete-property/ reusable;
	no-map;
};
EOF
  "$CC" -E -nostdinc -undef -D__DTS__ -x assembler-with-cpp \
    -Iinclude -Iarch/arm64/boot/dts "$qcom/glymur-asus-ascent-qn10.dts" -o board.pp
  mkdir -p "$out/qcom"
  dtb="$out/qcom/glymur-asus-ascent-qn10.dtb"
  dtc -I dts -O dtb -o "$dtb" board.pp
  test "$(fdtget "$dtb" / compatible)" = 'asus,ascent-qn10 qcom,glymur'
  test "$(fdtget "$dtb" /soc@0/usb@a600000 role-switch-default-mode)" = 'host'
''
