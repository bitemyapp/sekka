# Sourced by the immutable job-started hook, before any workflow steps.
# The only PR workflow admitted is main's trusted gate; ordinary PR-owned
# workflows remain forbidden even if they remove their YAML conditions.
sekka_runner_admitted() {
  [[ ${GITHUB_REPOSITORY:-} == bitemyapp/sekka ]] || return 1
  local main_pr=bitemyapp/sekka/.github/workflows/pr.yml@refs/heads/main
  # The job image supplies its architecture before any checkout or workflow
  # step. The ARM runner takes main's trusted PR gate and hand-started ISO
  # builds from main, never a workflow file from another branch.
  case ${1:?the runner image supplies its system} in
    aarch64-linux)
      [[ ${GITHUB_REF:-} == refs/heads/main ]] || return 1
      case "${GITHUB_EVENT_NAME:-}:${GITHUB_WORKFLOW_REF:-}" in
        "pull_request_target:$main_pr" | "workflow_dispatch:$main_pr") return 0 ;;
        workflow_dispatch:bitemyapp/sekka/.github/workflows/iso.yml@refs/heads/main) return 0 ;;
        *) return 1 ;;
      esac ;;
    x86_64-linux) ;;
    *) return 1 ;;
  esac
  [[ ${GITHUB_REF:-} == refs/heads/main ]] || return 1
  case ${GITHUB_EVENT_NAME:-} in
    workflow_dispatch | schedule | push) return 0 ;;
    pull_request_target)
      [[ ${GITHUB_WORKFLOW_REF:-} == "$main_pr" ]] ;;
    *) return 1 ;;
  esac
}
