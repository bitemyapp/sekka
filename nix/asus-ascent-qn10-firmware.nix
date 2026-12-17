# Upstream redistributable linux-firmware blobs that landed after nixpkgs'
# locked 20261124 snapshot and are needed by the ASUS Ascent QN10 (Glymur):
#
# - ath12k/QCC2072/hw1.0/board-2.bin (2026-11-30, 1719b915d60b): adds the
#   QN10's Foxconn NCM820A PCI subsystem ID (17cb:1112 sub 105b:e14f).
# - ath12k/WCN7850/hw2.0/board-2.bin (2026-11-30, 13c0f7407dba): adds ASUS
#   Snapdragon X2 WCN7850 board entries.
# - qcom/glymur/usb4.bin and usb4_v2.bin (2026-11-29, 41a5089b2bc3): Glymur
#   USB4 router firmware.
{
  fetchurl,
  lib,
  stdenvNoCC,
}:
let
  fw =
    commit: path: hash:
    fetchurl {
      name = lib.replaceStrings [ "/" ] [ "-" ] path;
      url = "https://gitlab.com/kernel-firmware/linux-firmware/-/raw/${commit}/${path}";
      inherit hash;
    };
  qcc2072Board = fw "1719b915d60b122a97aaf0ceb3f3386eafc96c53" "ath12k/QCC2072/hw1.0/board-2.bin"
    "sha256-xGu5nBKhLJlqDb9d0vwa7RKfnhqqnrhRkr14q21BRoI=";
  wcn7850Board = fw "13c0f7407dba912d9f29acd230e825977f28a0d6" "ath12k/WCN7850/hw2.0/board-2.bin"
    "sha256-FIA4LHKhXAe/1JiB5QJgFQQY9ARZlVZikh5CGY7A0+4=";
  glymurUsb4 = fw "41a5089b2bc3fd921b52c0b5bf52ec7e98b52b34" "qcom/glymur/usb4.bin"
    "sha256-Dy65kUkM4mt9OTLyr0SYf2HgM/W2ieW/dkL0V6E8ux0=";
  glymurUsb4v2 = fw "41a5089b2bc3fd921b52c0b5bf52ec7e98b52b34" "qcom/glymur/usb4_v2.bin"
    "sha256-L8WdPbo4ITXe/YXcMDBSyFrvsiAB9nXzOt4Lf2pSlj8=";
in
stdenvNoCC.mkDerivation {
  pname = "asus-ascent-qn10-firmware";
  version = "20261130";
  dontUnpack = true;
  dontFixup = true;

  installPhase = ''
    install -Dm444 ${qcc2072Board} "$out/lib/firmware/ath12k/QCC2072/hw1.0/board-2.bin"
    install -Dm444 ${wcn7850Board} "$out/lib/firmware/ath12k/WCN7850/hw2.0/board-2.bin"
    install -Dm444 ${glymurUsb4} "$out/lib/firmware/qcom/glymur/usb4.bin"
    install -Dm444 ${glymurUsb4v2} "$out/lib/firmware/qcom/glymur/usb4_v2.bin"
  '';

  meta = {
    description = "Updated upstream linux-firmware blobs for the ASUS Ascent QN10 (Glymur)";
    homepage = "https://gitlab.com/kernel-firmware/linux-firmware";
    license = lib.licenses.unfreeRedistributableFirmware;
    platforms = lib.platforms.linux;
    # Take precedence over nixpkgs' linux-firmware (priority 6) in hardware.firmware.
    priority = 1;
    sourceProvenance = with lib.sourceTypes; [ binaryFirmware ];
  };
}
