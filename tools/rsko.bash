# Bash completion for rsko.
# Install: source /path/to/rsko/tools/rsko.bash
# Or copy to /usr/share/bash-completion/completions/rsko

_rsko_complete() {
    local cur prev
    cur="${COMP_WORDS[COMP_CWORD]}"
    prev="${COMP_WORDS[COMP_CWORD - 1]}"

    case "$prev" in
        --config | --socket)
            COMPREPLY=($(compgen -f -- "$cur"))
            return
            ;;
        -C | --working-directory)
            COMPREPLY=($(compgen -d -- "$cur"))
            return
            ;;
        -e | --command)
            return
            ;;
    esac

    if [[ "$cur" == --config=* ]]; then
        COMPREPLY=($(compgen -f -- "${cur#--config=}"))
        return
    fi
    if [[ "$cur" == --socket=* ]]; then
        COMPREPLY=($(compgen -f -- "${cur#--socket=}"))
        return
    fi
    if [[ "$cur" == --working-directory=* ]]; then
        COMPREPLY=($(compgen -d -- "${cur#--working-directory=}"))
        return
    fi

    if [[ "$cur" == -* ]]; then
        COMPREPLY=($(compgen -W "--config -C --working-directory -e --command --server --socket -h --help -V --version" -- "$cur"))
    fi
}

complete -F _rsko_complete rsko
