{ nixpkgs, system }:
let
  pkgs = nixpkgs.legacyPackages.${system};
  configuration =
    enabled: extra:
    (nixpkgs.lib.nixosSystem {
      inherit system;
      modules = [
        ../../installer/genkan/rust/system/tuning.nix
        { calamares.tuning.enable = enabled; }
        extra
      ];
    }).config;
  enabled = configuration true { };
  disabled = configuration false { };
  custom = configuration true {
    nix.daemonCPUSchedPolicy = "batch";
    boot.kernel.sysctl = {
      "vm.vfs_cache_pressure" = 75;
      "vm.watermark_boost_factor" = 5000;
      "vm.compaction_proactiveness" = 10;
    };
    systemd.services.nix-daemon.serviceConfig.CPUWeight = 50;
    systemd.user.slices.app-background.sliceConfig.CPUWeight = 30;
  };
in
assert enabled.systemd.user.slices.app-background.sliceConfig.CPUWeight == 20;
assert enabled.nix.daemonCPUSchedPolicy == "idle";
assert enabled.nix.daemonIOSchedClass == "idle";
assert enabled.boot.kernel.sysctl."vm.vfs_cache_pressure" == 100;
assert enabled.boot.kernel.sysctl."vm.watermark_boost_factor" == 15000;
assert enabled.boot.kernel.sysctl."vm.compaction_proactiveness" == 20;
assert builtins.any (
  rule: rule.name == "codex" && rule.nice == -4 && rule.sched == "normal"
) enabled.services.ananicy.extraRules;
assert !(disabled.systemd.user.services ? sekka-agent-workloads);
assert !(disabled.environment.etc ? "sekka/background-scheduling");
assert !disabled.services.ananicy.enable;
assert custom.nix.daemonCPUSchedPolicy == "batch";
assert custom.boot.kernel.sysctl."vm.vfs_cache_pressure" == 75;
assert custom.boot.kernel.sysctl."vm.watermark_boost_factor" == 5000;
assert custom.boot.kernel.sysctl."vm.compaction_proactiveness" == 10;
assert custom.systemd.services.nix-daemon.serviceConfig.CPUWeight == 50;
assert custom.systemd.user.slices.app-background.sliceConfig.CPUWeight == 30;
pkgs.runCommand "sekka-scheduling-policy" { nativeBuildInputs = [ pkgs.python3 ]; } ''
  test -d ${enabled.services.ananicy.rulesProvider}/etc/ananicy.d
  mkdir -p source/nix/scheduling source/tests
  cp ${./agent-workloads.py} source/nix/scheduling/agent-workloads.py
  cp ${../../tests/test_agent_workloads.py} source/tests/test_agent_workloads.py
  cp ${./filter-rules.py} source/nix/scheduling/filter-rules.py
  cp ${../../tests/test_ananicy_rules.py} source/tests/test_ananicy_rules.py
  python3 -m unittest discover -s source/tests -p test_agent_workloads.py -v
  python3 -m unittest discover -s source/tests -p test_ananicy_rules.py -v
  touch $out
''
