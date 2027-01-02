# shellcheck shell=bash
# Sekka's bash, for a person's own terminals: calamares.terminalShell = "bash"
# (default.nix sources this from /etc/bashrc). What Sekka's fish set up, in
# bash: omarchy-fish 1.5.0's settings and commands, Omarchy's Starship prompt,
# fzf searches on fzf.fish's keys, zoxide and mise, with Flyline in place of
# readline. Parts are adapted from Omarchy, omarchy-fish and fzf.fish (MIT,
# see LICENSE). ~/.bashrc runs after this and can change any of it;
# `enable -d flyline` there goes back to readline.

# Flyline: suggestions from your history as you type, highlighting and a
# completion menu. Not on the Linux console, which can't show it. Set towards
# fish: suggestions as ghost text, without a menu that opens as you type (Tab
# opens it); the terminal draws the cursor; no animations.
_sekka_flyline=
if [[ $TERM != linux ]] && enable -f @flyline@ flyline; then
  _sekka_flyline=1
  flyline --show-animations false --enable-easter-eggs false
  flyline set-cursor --backend terminal
  flyline suggestions --auto-suggest false --auto-suggest-inline true
fi

# History, as Omarchy keeps it.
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
# Ctrl+Alt+S Git status. Ctrl+R searches history: Flyline's own search, or
# fzf's on the console. fzf's key-binding functions only: its completion.bash
# would add ~25 ms before the first prompt.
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

if [[ -n $_sekka_flyline ]]; then
  flyline key bind Ctrl+Alt+f 'always=runBashCommand(fzf-file-widget)'
  flyline key bind Ctrl+Alt+l 'always=runBashCommand(_sekka_fzf_git_log)'
  flyline key bind Ctrl+Alt+s 'always=runBashCommand(_sekka_fzf_git_status)'
else
  bind -m emacs-standard -x '"\e\C-f": fzf-file-widget'
  bind -m emacs-standard -x '"\e\C-l": _sekka_fzf_git_log'
  bind -m emacs-standard -x '"\e\C-s": _sekka_fzf_git_status'
fi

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
