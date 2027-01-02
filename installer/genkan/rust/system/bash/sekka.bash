# shellcheck shell=bash
# Sekka's bash, for a person's own terminals: calamares.terminalShell = "bash"
# (default.nix sources this from /etc/bashrc). What Sekka's fish set up, in
# bash: omarchy-fish 1.5.0's settings and commands, Omarchy's Starship prompt,
# fzf searches on fzf.fish's keys, zoxide and mise, and Omarchy's readline
# settings. Parts are adapted from Omarchy, omarchy-fish and fzf.fish (MIT,
# see LICENSE). ~/.bashrc runs after this and can change any of it.

# Readline as Omarchy sets it up (inputrc, Omarchy's unchanged): ↑ and ↓
# search history for what's typed so far, and Tab cycles through the
# completions, ignoring case. Not if you have your own inputrc, which
# readline has already read.
#
# Decided on purpose, not overlooked (the project's owner, 2027-01-01):
# readline, so nothing suggests or highlights as you type; its emacs keys,
# not vi's; Tab cycling, as Omarchy binds it; and a person's own inputrc
# taking the place of all of this rather than adding to it. A change to
# any of them is not a fix: raise it with the owner. DEVELOPERS.md ("The
# terminal shell", "Decided on purpose") says what each costs, and
# checks.bash fails without the last three.
if [[ -z ${INPUTRC-} && ! -e ~/.inputrc ]]; then
  bind -f @inputrc@
fi

# History, as Omarchy keeps it. Decided on purpose (the project's owner,
# 2027-01-01; DEVELOPERS.md, "Decided on purpose"): fish's history isn't
# imported, which would write to people's files on an update.
shopt -s histappend
HISTCONTROL=ignoreboth
HISTSIZE=32768
HISTFILESIZE=$HISTSIZE

# omarchy-fish's environment (conf.d/envs.fish).
[[ -n ${EDITOR-} ]] && export SUDO_EDITOR=$EDITOR
export BAT_THEME=ansi
export FZF_DEFAULT_OPTS='--cycle --layout=default --height=90% --preview-window=wrap --marker="*"'
export MANROFFOPT=-c
export MANPAGER="sh -c 'col -bx | bat -l man -p'"
# Omarchy's prompt, unless you have your own.
if [[ -z ${STARSHIP_CONFIG-} && ! -e ~/.config/starship.toml ]]; then
  export STARSHIP_CONFIG=@starshipConfig@
fi

# mise, then Starship and zoxide, whose init was generated with the system
# (prompt-init.bash).
eval "$(@mise@ activate bash)"
source @promptInit@/starship.bash
source @promptInit@/zoxide.bash

# Titles as fish sets them: at the prompt the directory, shortened as fish's
# prompt_pwd shortens it (~/w/sekka); while a command runs, its name. Not on
# the Linux console, which has no title.
_sekka_idle_title() {
  local status=$? dir=$PWD short= part
  if [[ $dir == "$HOME" || $dir == "$HOME"/* ]]; then
    dir="~${dir#"$HOME"}"
  fi
  while [[ $dir == */* ]]; do
    part=${dir%%/*}
    dir=${dir#*/}
    if [[ $part == .* ]]; then short+=${part:0:2}/; else short+=${part:0:1}/; fi
  done
  printf '\e]2;%s\a' "$short$dir"
  return "$status"
}
_sekka_set_title() {
  local cmd=${ HISTTIMEFORMAT= history 1; }
  # history pads the number to five columns, then adds * for an edited
  # entry or a space, then a space.
  cmd=${cmd#*[0-9][* ] }
  cmd=${cmd%%[[:space:]]*}
  REPLY=${cmd:+$'\e]2;'"${cmd##*/}"$'\a'}
}
if [[ $TERM != linux ]]; then
  if [[ ${PROMPT_COMMAND@a} == *a* ]]; then
    PROMPT_COMMAND+=(_sekka_idle_title)
  else
    PROMPT_COMMAND+=${PROMPT_COMMAND:+$'\n'}_sekka_idle_title
  fi
  PS0+='${| _sekka_set_title; }'
fi

# fzf searches on fzf.fish's keys: Ctrl+Alt+F files, Ctrl+Alt+L Git log,
# Ctrl+Alt+S Git status. fzf's own keys stay: Ctrl+R history, Ctrl+T files,
# Alt+C cd. fzf's key-binding functions only: its completion.bash would add
# ~25 ms before the first prompt.
source @fzfKeyBindings@

_sekka_insert() {
  READLINE_LINE=${READLINE_LINE:0:READLINE_POINT}$1${READLINE_LINE:READLINE_POINT}
  READLINE_POINT=$((READLINE_POINT + ${#1}))
}

# Commits picked from git log; inserts their hashes.
_sekka_fzf_git_log() {
  git rev-parse --git-dir &>/dev/null || return 0
  local picked
  picked=$(git log --no-show-signature --color=always --date=short \
      --format='%C(bold blue)%h%C(reset) - %C(cyan)%ad%C(reset) %C(yellow)%d%C(reset) %s %C(dim)[%an]%C(reset)' |
    fzf --ansi --multi --scheme=history --prompt='Git log> ' \
      --preview='git show --color=always --stat --patch {1}' |
    awk '{ printf "%s ", $1 }')
  [[ -n $picked ]] && _sekka_insert "${picked% }"
  return 0
}

# Changed files picked from git status; inserts their paths.
_sekka_fzf_git_status() {
  git rev-parse --git-dir &>/dev/null || return 0
  local line path quoted picked=
  while IFS= read -r line; do
    path=${line:3}
    path=${path##* -> }
    printf -v quoted '%q' "$path"
    picked+="$quoted "
  done < <(git -c color.status=always status --short |
    fzf --ansi --multi --prompt='Git status> ' \
      --preview='git diff --color=always HEAD -- {-1} 2>/dev/null | head -500' |
    sed 's/\x1b\[[0-9;]*m//g')
  [[ -n $picked ]] && _sekka_insert "${picked% }"
  return 0
}

# In vi mode too (set -o vi), as fzf binds its own keys.
for _sekka_keymap in emacs-standard vi-insert vi-command; do
  bind -m "$_sekka_keymap" -x '"\e\C-f": fzf-file-widget'
  bind -m "$_sekka_keymap" -x '"\e\C-l": _sekka_fzf_git_log'
  bind -m "$_sekka_keymap" -x '"\e\C-s": _sekka_fzf_git_status'
done
unset _sekka_keymap

# omarchy-fish's commands. Its AI-agent shortcuts, Git worktree helpers and
# image, video and disk helpers are left out.
alias ls='eza -lh --group-directories-first --icons=auto'
alias lsa='ls -a'
alias lt='eza --tree --level=2 --long --icons --git'
alias lta='lt -a'
alias ff="fzf --preview 'bat --style=numbers --color=always {}'"
eff() { local file; file=$(ff) && [[ -n $file ]] && $EDITOR "$file" "$@"; }
sff() {
  if (($# == 0)); then
    echo "Usage: sff <destination> (e.g. sff host:/tmp/)"
    return 1
  fi
  local file
  file=$(find . -type f -printf '%T@\t%p\n' | sort -rn | cut -f2- | ff) && [[ -n $file ]] && scp "$file" "$1"
}

# cd falls back to zoxide.
zd() {
  if (($# == 0)); then
    builtin cd ~ || return
  elif [[ -d $1 ]]; then
    builtin cd "$1" || return
  else
    if ! z "$@"; then
      echo "Error: Directory not found"
      return 1
    fi
    printf "\U000F17A9 "
    pwd
  fi
}
alias cd=zd

open() (xdg-open "$@" >/dev/null 2>&1 &)
alias ..='cd ..'
alias ...='cd ../..'
alias ....='cd ../../..'
alias g=git
alias gcm='git commit -m'
alias gcam='git commit -a -m'
alias gcad='git commit -a --amend'
alias d=docker
alias r=rails
t() { tmux attach || tmux new -s Work; }
n() { if (($# == 0)); then command nvim .; else command nvim "$@"; fi; }
