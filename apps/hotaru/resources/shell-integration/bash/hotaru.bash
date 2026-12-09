# Hotaru cwd/title integration, also safe to source manually after .bashrc.
# SPDX-License-Identifier: MIT
[[ $- == *i* && -z ${_hotaru_bash_loaded-} ]] || return
_hotaru_bash_loaded=1
_hotaru_last_pwd=

_hotaru_prompt() {
    builtin local "result=$?" "path=${PWD-}" "host=${HOSTNAME-}"
    builtin local LC_ALL=C
    [[ $path == /* && ${#path} -le 4096 && $host != *[!a-zA-Z0-9.-]* && -n $host ]] || return "$result"
    if builtin test "$path" != "$_hotaru_last_pwd"; then
        builtin local encoded= char hex index
        # Percent-encode bytes, including '%' and control bytes. URI text can
        # never terminate OSC or inject another terminal control sequence.
        for ((index=0; index<${#path}; index++)); do
            char=${path:index:1}
            case $char in
                [a-zA-Z0-9/._~-]) encoded+=$char ;;
                *) builtin printf -v hex '%%%02X' "'$char"; encoded+=$hex ;;
            esac
        done
        _hotaru_encoded_pwd=$encoded
        _hotaru_last_pwd=$path
    fi
    # A nested shell may have reported a different cwd since our last prompt.
    builtin printf '\033]7;file://%s%s\007' "$host" "$_hotaru_encoded_pwd" > /dev/tty
    return "$result"
}

# Run first and return the incoming status, so existing prompt commands see the
# same $? and retain their original order. Do not change PS1/PS0 or DEBUG traps.
_hotaru_prompt_declaration=$(builtin declare -p PROMPT_COMMAND 2>/dev/null)
_hotaru_prompt_flags=
if builtin test "${_hotaru_prompt_declaration#declare -}" != "$_hotaru_prompt_declaration"; then
    _hotaru_prompt_flags=${_hotaru_prompt_declaration#declare -}
    _hotaru_prompt_flags=${_hotaru_prompt_flags%% *}
fi
if builtin test "${_hotaru_prompt_flags#*r}" != "$_hotaru_prompt_flags" || \
   builtin test "${_hotaru_prompt_flags#*A}" != "$_hotaru_prompt_flags"; then
    : # A readonly or associative prompt setting is left alone.
elif builtin test "${_hotaru_prompt_flags#*a}" != "$_hotaru_prompt_flags"; then
    PROMPT_COMMAND=('_hotaru_prompt' "${PROMPT_COMMAND[@]}")
else
    PROMPT_COMMAND="_hotaru_prompt${PROMPT_COMMAND:+; $PROMPT_COMMAND}"
fi
builtin unset _hotaru_prompt_declaration _hotaru_prompt_flags
