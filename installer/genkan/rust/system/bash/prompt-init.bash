# shellcheck shell=bash
# Builds $out/starship.bash and $out/zoxide.bash: Starship's and zoxide's
# bash init, generated with the system rather than on each shell start, with
# the changes Omarchy's default/bash/init makes to them (commit bc32544; MIT,
# see LICENSE): Starship's command timer reads $EPOCHREALTIME rather than
# starting `starship time` before and after each command; its continuation
# prompt is fixed for Omarchy's prompt; zoxide records directories in the
# background. The build fails if either init no longer has what it changes.
# Run by default.nix with $starship (the executable), $starshipConfig
# (Omarchy's starship.toml) and zoxide on PATH.
set -euo pipefail

export HOME=$TMPDIR
fail() {
  echo "prompt-init: $*" >&2
  exit 1
}
replace() {
  local -n text=$1
  [[ $text == *"$2"* ]] || fail "$3: no longer has: $2"
  text=${text//"$2"/"$4"}
}

mkdir -p "$out"

starship_init=$("$starship" init bash --print-full-init)
replace starship_init "STARSHIP_START_TIME=\$($starship time)" starship \
  '_sekka_starship_now STARSHIP_START_TIME'
replace starship_init "STARSHIP_END_TIME=\$($starship time)" starship \
  '_sekka_starship_now STARSHIP_END_TIME'
replace starship_init 'if [[ "${PS0-}" != *"starship_preexec_ps0"* ]]; then' starship \
  'if [[ "${PS0-}" != *"STARSHIP_START_TIME"* ]]; then'
replace starship_init 'STARSHIP_START_TIME="$(starship_preexec_ps0)"' starship \
  'STARSHIP_START_TIME=${EPOCHREALTIME/[.,]/},STARSHIP_START_TIME/=1000'
# Omarchy's prompt sets no continuation prompt, so Starship's is fixed: keep
# it, unless another prompt or NO_COLOR is in use.
ps2=$(STARSHIP_CONFIG=$starshipConfig STARSHIP_SHELL=bash "$starship" prompt --continuation)
[[ -n $ps2 ]] || fail "starship printed no continuation prompt"
printf -v ps2 '%q' "$ps2"
replace starship_init "PS2=\"\$($starship prompt --continuation)\"" starship \
  "if [[ \${STARSHIP_CONFIG-} == \"$starshipConfig\" && -z \${NO_COLOR+set} ]]; then
    PS2=$ps2
else
    PS2=\"\$($starship prompt --continuation)\"
fi"
[[ $starship_init != *"\$($starship time)"* ]] || fail "starship: still times commands with starship time"
{
  cat <<'EOF'
# Starship's bash init, as prompt-init.bash changes it.
_sekka_starship_now() {
  local t=${EPOCHREALTIME/[.,]/}
  printf -v "$1" '%s' "${t%???}"
}
EOF
  printf '%s\n' "$starship_init"
} >"$out/starship.bash"

zoxide_init=$(zoxide init bash)
replace zoxide_init '\command zoxide add -- "${__zoxide_oldpwd}"' zoxide \
  '(\command zoxide add -- "${__zoxide_oldpwd}" </dev/null >/dev/null 2>&1 &)'
{
  echo "# zoxide's bash init, as prompt-init.bash changes it."
  printf '%s\n' "$zoxide_init"
} >"$out/zoxide.bash"

bash -n "$out/starship.bash"
bash -n "$out/zoxide.bash"
