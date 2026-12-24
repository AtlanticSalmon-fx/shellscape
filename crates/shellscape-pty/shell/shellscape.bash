# Shellscape shell integration for bash (OSC 133).
# bash can't be injected automatically; add to ~/.bashrc:
#   [[ -n "$SHELLSCAPE_SHELL_DIR" ]] && source "$SHELLSCAPE_SHELL_DIR/shellscape.bash"
[[ $- == *i* ]] || return 0
[[ -n "$__shellscape_loaded" ]] && return 0
__shellscape_loaded=1
__shellscape_ran=
__shellscape_in_prompt=

__shellscape_prompt() {
    local ret=$?
    __shellscape_in_prompt=1
    [[ -n "$__shellscape_ran" ]] && printf '\e]133;D;%s\a' "$ret"
    __shellscape_ran=
    printf '\e]7;file://%s%s\a' "$HOSTNAME" "$(__shellscape_urlencode "$PWD")"
    printf '\e]133;A\a'
}

__shellscape_urlencode() {
    local LC_ALL=C s="$1" out="" c i
    for (( i = 0; i < ${#s}; i++ )); do
        c="${s:i:1}"
        case "$c" in
            [a-zA-Z0-9._~/-]) out+="$c" ;;
            *) printf -v c '%%%02X' "'$c"; out+="$c" ;;
        esac
    done
    printf '%s' "$out"
}

__shellscape_debug() {
    [[ -n "$__shellscape_in_prompt" || -n "$__shellscape_ran" ]] && return
    [[ -n "$COMP_LINE" ]] && return
    __shellscape_ran=1
    # The whole command line (for tables, rerun) from history; falls back
    # to the first simple command when history is off.
    local cmd
    cmd=$(HISTTIMEFORMAT= builtin history 1 2>/dev/null)
    if [[ $cmd =~ ^[[:space:]]*[0-9]+[*]?[[:space:]]+(.*)$ ]]; then
        cmd=${BASH_REMATCH[1]}
    else
        cmd=$BASH_COMMAND
    fi
    printf '\e]133;C;cmdline_url=%s\a' "$(__shellscape_urlencode "$cmd")"
}

# Where typing starts (OSC 133 B), at the very end of the prompt; added
# after the other prompt commands since some (starship, …) rewrite PS1.
__shellscape_prompt_end() {
    __shellscape_in_prompt=
    [[ $PS1 == *'133;B'* ]] || PS1+=$'\\[\e]133;B\a\\]'
}

PROMPT_COMMAND="__shellscape_prompt${PROMPT_COMMAND:+;$PROMPT_COMMAND};__shellscape_prompt_end"
trap '__shellscape_debug' DEBUG
