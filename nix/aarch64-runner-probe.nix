# CI supplies a fresh run and attempt so each preflight exercises the daemon.
{ run }:
let
  source = builtins.getFlake ("git+file://" + toString ../. + "?shallow=1");
  pkgs = source.inputs.nixpkgs.legacyPackages.aarch64-linux;
in
pkgs.runCommandCC "sekka-aarch64-runner-${run}" { requiredSystemFeatures = [ "kvm" ]; } ''
  cat > probe.c <<'C'
  #ifndef __aarch64__
  #error Expected native AArch64 code
  #endif
  #include <fcntl.h>
  #include <linux/kvm.h>
  #include <stdio.h>
  #include <sys/ioctl.h>
  int main(void) {
    int kvm = open("/dev/kvm", O_RDWR);
    if (kvm < 0) { perror("open /dev/kvm"); return 1; }
    int api = ioctl(kvm, KVM_GET_API_VERSION, 0);
    if (api != KVM_API_VERSION) { fprintf(stderr, "unexpected KVM API %d\n", api); return 1; }
    printf("Native AArch64 executable, KVM API %d\n", api);
    return 0;
  }
  C
  $CC -Wall -Werror probe.c -o probe
  ./probe > "$out"
''
