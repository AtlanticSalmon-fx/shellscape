# Shellscape bootstrap: restore the user's ZDOTDIR, load their .zshenv,
# then add shell integration. zsh reads the remaining startup files
# (.zprofile, .zshrc, .zlogin) from the restored ZDOTDIR.
if [[ -n "$SHELLSCAPE_ORIG_ZDOTDIR" ]]; then
    ZDOTDIR="$SHELLSCAPE_ORIG_ZDOTDIR"
else
    unset ZDOTDIR
fi
unset SHELLSCAPE_ORIG_ZDOTDIR
[[ -f "${ZDOTDIR:-$HOME}/.zshenv" ]] && source "${ZDOTDIR:-$HOME}/.zshenv"
[[ -n "$SHELLSCAPE_SHELL_DIR" ]] && source "$SHELLSCAPE_SHELL_DIR/shellscape.zsh"
