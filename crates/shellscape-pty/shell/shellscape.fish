# Shellscape shell integration for fish (OSC 133).
status is-interactive; or exit
set -q __shellscape_loaded; and exit
set -g __shellscape_loaded 1

function __shellscape_prompt --on-event fish_prompt
    if set -q __shellscape_ran
        printf '\e]133;D;%s\a' $__shellscape_status
        set -e __shellscape_ran
    end
    printf '\e]7;file://%s%s\a' $hostname (string escape --style=url -- $PWD)
    printf '\e]133;A\a'
end

function __shellscape_preexec --on-event fish_preexec
    set -g __shellscape_ran 1
    printf '\e]133;C;cmdline_url=%s\a' (string escape --style=url -- $argv[1])
end

function __shellscape_postexec --on-event fish_postexec
    set -g __shellscape_status $status
end
