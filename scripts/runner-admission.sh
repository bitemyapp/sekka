# Sourced by the immutable job-started hook, before any workflow steps.
# The only PR workflow admitted is main's trusted gate; ordinary PR-owned
# workflows remain forbidden even if they remove their YAML conditions.
sekka_runner_admitted() {
  [[ ${GITHUB_REPOSITORY:-} == bitemyapp/sekka ]] || return 1
  local main_pr=bitemyapp/sekka/.github/workflows/pr.yml@refs/heads/main
  # The job image supplies its architecture before any checkout or workflow
  # step. Only the ARM candidate workflow can use the porting branch.
  case ${1:?the runner image supplies its system} in
    aarch64-linux)
      if [[ ${GITHUB_REF:-} == refs/heads/main && ${GITHUB_WORKFLOW_REF:-} == "$main_pr" ]]; then
        case ${GITHUB_EVENT_NAME:-} in
          pull_request_target | workflow_dispatch) return 0 ;;
        esac
      fi
      case "${GITHUB_REF:-}:${GITHUB_EVENT_NAME:-}" in
        refs/heads/main:workflow_dispatch | refs/heads/codex/aarch64-install-iso:workflow_dispatch | refs/heads/codex/aarch64-install-iso:push) ;;
        *) return 1 ;;
      esac
      [[ ${GITHUB_WORKFLOW_REF:-} == "bitemyapp/sekka/.github/workflows/iso.yml@$GITHUB_REF" ]]
      return ;;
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
