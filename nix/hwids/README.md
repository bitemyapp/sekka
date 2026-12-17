# Hardware IDs for Sekka's own boards

systemd-stub picks a device tree on an ACPI-only boot by matching the
machine's hardware IDs (CHIDs, from SMBIOS) against a `.hwids` section. Sekka
builds that section from systemd's database (`src/boot/hwids/aa64` in
systemd, installed by `systemdUkify`) plus these files, which use its format.

Each file lists `systemd-analyze chid` types 3 to 10. Each of those includes
the product name, the SKU or the baseboard, so it names only that model.
Types 0 to 2 change with every BIOS version; types 11 to 14 are shared with
other models from the same manufacturer and family.

- `asus-ascent-qn10.json`: `systemd-analyze chid` on the QN10 build machine,
  BIOS `QN10GLMQ.0209.2026.0818.1030`, 2026-12-11 (manufacturer `ASUS`,
  family `MiniPC`, product `QN10`, SKU `ASUS-ASCENT-QN10`, baseboard
  `ASUSTeK COMPUTER INC.` / `ELMQN10`).
- `hp-omnibook-5-16-bf1xxx.json`: from the HP OmniBook 5 16 bring-up,
  [theflyingrahul/linux-hp-omnibook-5-glymur](https://github.com/theflyingrahul/linux-hp-omnibook-5-glymur)
  `captures/2026-11-10-k20/stubble-hwids/json/`, BIOS F.06 (manufacturer
  `HP`, family `103C_5335KV HP OmniBook 5`, product
  `HP OmniBook 5 Laptop 16-bf1xxx`, SKU `D3ZN3UA#ABA`, baseboard `HP` /
  `8F47`).
