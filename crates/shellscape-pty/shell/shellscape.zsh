# Shellscape shell integration for zsh: marks prompts and commands with
# OSC 133 so the terminal can turn each command into a block.
# Loaded automatically by Shellscape; you can also `source` it yourself.

[[ -o interactive ]] || return 0
[[ -n "$__shellscape_loaded" ]] && return 0
typeset -g __shellscape_loaded=1 __shellscape_ran=

__shellscape_urlencode() {
    emulate -L zsh
    local LC_ALL=C s="$1" out="" c i
    for (( i = 1; i <= ${#s}; i++ )); do
        c="${s[i]}"
        case "$c" in
            [a-zA-Z0-9._~/-]) out+="$c" ;;
            *) out+=$(printf '%%%02X' "'$c") ;;
        esac
    done
    print -rn -- "$out"
}

__shellscape_precmd() {
    local ret=$?
    [[ -n "$__shellscape_ran" ]] && printf '\e]133;D;%s\a' "$ret"
    __shellscape_ran=
    # Working directory (OSC 7), so new tabs and panes can start there.
    printf '\e]7;file://%s%s\a' "${HOST}" "$(__shellscape_urlencode "$PWD")"
    printf '\e]133;A\a'
}

__shellscape_preexec() {
    __shellscape_ran=1
    printf '\e]133;C;cmdline_url=%s\a' "$(__shellscape_urlencode "$1")"
}

# Run first so $? is still the command's exit status.
typeset -ga precmd_functions preexec_functions
precmd_functions=(__shellscape_precmd ${precmd_functions:#__shellscape_precmd})
preexec_functions+=(__shellscape_preexec)
