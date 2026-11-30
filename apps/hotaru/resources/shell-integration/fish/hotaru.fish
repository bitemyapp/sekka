# Hotaru cwd/title integration; loaded after normal Fish configuration.
# SPDX-License-Identifier: MIT
status is-interactive; or return
set -q _hotaru_fish_loaded; and return
set -g _hotaru_fish_loaded 1
set -g _hotaru_last_pwd ''

function _hotaru_prompt --on-event fish_prompt --on-variable PWD
    set -l result $status
    if status is-command-substitution
        return $result
    end
    if test (string length -- "$PWD") -le 4096; and string match -rq '^/[\s\S]*$' -- "$PWD"; and string match -rq '^[a-zA-Z0-9.-]+$' -- "$hostname"
        if test "$PWD" != "$_hotaru_last_pwd"
            set -g _hotaru_encoded_pwd (string escape --style=url -- "$PWD")
            set -g _hotaru_last_pwd "$PWD"
        end
        # A nested shell may have reported a different cwd since our last prompt.
        printf '\e]7;file://%s%s\a' "$hostname" "$_hotaru_encoded_pwd" > /dev/tty
    end
    return $result
end
