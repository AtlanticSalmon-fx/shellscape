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

# Where typing starts (OSC 133 B): zle has drawn the prompt by now, so the
# cursor is right after it. Used for inline suggestions.
__shellscape_line_init() {
    builtin print -rn -- $'\e]133;B\a' >"${TTY:-/dev/tty}"
}
# The same mark at the end of the prompt itself, so it is sent again
# whenever zsh redraws the prompt (`zle reset-prompt`: oh-my-zsh's async
# git status fills in after line-init and shifts where typing starts).
# Re-added before every prompt, after the theme's hooks, because themes
# rebuild PROMPT in precmd.
__shellscape_prompt_mark() {
    [[ $PS1 == *$'\e]133;B'* ]] || PS1+=$'%{\e]133;B\a%}'
}
# Hooked in from the first prompt, not now: this file loads before
# ~/.zshrc, and frameworks there (oh-my-zsh's key-bindings) replace
# zle-line-init outright. Added afterwards, add-zle-hook-widget keeps
# their widget and calls ours too.
__shellscape_hook_line_init() {
    precmd_functions=(${precmd_functions:#__shellscape_hook_line_init})
    # Last, so it sees the PROMPT a theme builds in its own precmd.
    precmd_functions=(${precmd_functions:#__shellscape_prompt_mark} __shellscape_prompt_mark)
    __shellscape_prompt_mark
    # zle loads lazily: without a .zshrc that binds keys it isn't loaded
    # yet at the first prompt, and add-zle-hook-widget then does nothing.
    zmodload zsh/zle 2>/dev/null
    autoload -Uz add-zle-hook-widget 2>/dev/null || return 0
    add-zle-hook-widget line-init __shellscape_line_init
}

# Run first so $? is still the command's exit status.
typeset -ga precmd_functions preexec_functions
precmd_functions=(__shellscape_precmd ${precmd_functions:#__shellscape_precmd})
preexec_functions+=(__shellscape_preexec)
precmd_functions+=(__shellscape_hook_line_init)
