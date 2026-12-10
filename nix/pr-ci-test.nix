{ pkgs }:
pkgs.runCommand "trusted-pr-ci-tests"
  {
    nativeBuildInputs = [
      pkgs.python3
      pkgs.bash
      pkgs.actionlint
      pkgs.shellcheck
      pkgs.git
      pkgs.jq
      pkgs.util-linux
    ];
  }
  ''
    mkdir -p scripts tests
    cp ${../scripts/check-pr-trust.py} scripts/check-pr-trust.py
    cp ${../scripts/runner-admission.sh} scripts/runner-admission.sh
    cp ${../tests/test_pr_trust.py} tests/test_pr_trust.py
    cp ${../scripts/ci-retain.py} scripts/ci-retain.py
    cp ${../scripts/ci-named-checks.py} scripts/ci-named-checks.py
    cp ${../scripts/runner-git-cache.sh} scripts/runner-git-cache.sh
    cp ${../scripts/runner-supervisor.sh} scripts/runner-supervisor.sh
    cp ${../scripts/check_repo_guards.py} scripts/check_repo_guards.py
    cp ${../tests/test_ci_cache.py} tests/test_ci_cache.py
    cp ${../tests/test_ci_named_checks.py} tests/test_ci_named_checks.py
    cp ${../tests/test_runner_supervisor.py} tests/test_runner_supervisor.py
    cp ${../tests/test_repo_guards.py} tests/test_repo_guards.py
    python3 -m unittest discover -s tests -v
    shellcheck -s bash scripts/runner-admission.sh
    shellcheck scripts/runner-git-cache.sh scripts/runner-supervisor.sh ${../scripts/runner-host-setup.sh} ${../scripts/setup-aarch64-runner.sh}
    actionlint -config-file ${../.github/actionlint.yaml} ${../.github/workflows/pr.yml} ${../.github/workflows/cache.yml} ${../.github/workflows/nightly.yml} ${../.github/workflows/iso.yml} ${../.github/workflows/aizome.yml} ${../.github/workflows/release.yml}
    touch $out
  ''
