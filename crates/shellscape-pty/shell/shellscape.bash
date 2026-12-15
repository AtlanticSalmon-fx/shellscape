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
    printf '\e]7;file://%s%s\a' "$HOSTNAME" "$PWD"
    printf '\e]133;A\a'
}

__shellscape_debug() {
    [[ -n "$__shellscape_in_prompt" || -n "$__shellscape_ran" ]] && return
    [[ -n "$COMP_LINE" ]] && return
    __shellscape_ran=1
    printf '\e]133;C\a'
}

PROMPT_COMMAND="__shellscape_prompt${PROMPT_COMMAND:+;$PROMPT_COMMAND};__shellscape_in_prompt="
trap '__shellscape_debug' DEBUG
